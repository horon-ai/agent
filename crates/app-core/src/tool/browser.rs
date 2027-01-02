//! `browser`: use web pages in a real browser.
//!
//! [`horon_agent_browser`] drives the browser. This tool keeps one per session,
//! with a profile that is deleted afterwards, and shows a page as text. After an
//! action it shows only the lines that changed, so a page is read once however
//! many steps are taken on it.

use super::{Tool, ToolContext, ToolEffects, ToolOutput};
use crate::session_processes::{ProcessTicket, ToolProcessKind, register};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use horon_agent_browser::{Browser, Outline, Scroll};
use serde::Deserialize;
use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Seconds an action waits for the page.
const DEFAULT_WAIT: u64 = 15;
const MAX_WAIT: u64 = 120;
/// Characters of a page one answer shows.
const PAGE_CHARS: usize = 16_000;
/// Characters of what a script answers.
const VALUE_CHARS: usize = 20_000;
/// Errors of the page an action shows; `messages` shows all.
const ERRORS: usize = 3;
const ERROR_CHARS: usize = 300;

pub(crate) fn enabled() -> bool {
    crate::config::config().browser.enabled
}

pub struct BrowserTool;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Open,
    Look,
    Click,
    Type,
    Press,
    Select,
    Scroll,
    Wait,
    Evaluate,
    Screenshot,
    Messages,
    Back,
    Close,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum To {
    Up,
    #[default]
    Down,
    Top,
    Bottom,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    action: Action,
    url: Option<String>,
    target: Option<String>,
    text: Option<String>,
    key: Option<String>,
    script: Option<String>,
    #[serde(default)]
    to: To,
    size: Option<String>,
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    submit: bool,
    #[serde(default)]
    gone: bool,
    #[serde(default)]
    full_page: bool,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    accept_dialogs: bool,
    timeout_secs: Option<u64>,
}

impl Input {
    fn target(&self) -> Result<&str> {
        let target = self
            .target
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty());
        target.context("target is required: a mark such as e12 from the page, or a CSS selector")
    }

    fn text(&self) -> Result<&str> {
        self.text.as_deref().context("text is required")
    }
}

/// The browser one session uses.
struct Active {
    browser: Browser,
    visible: bool,
    /// The page as the model last saw it.
    seen: Mutex<Outline>,
    _resources: ProcessTicket,
}

// Lookups must not build a registry for the sessions that never open a page.
static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Active>>>> = OnceLock::new();

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn active(session_id: &str) -> Result<Arc<Active>> {
    SESSIONS
        .get()
        .and_then(|sessions| locked(sessions).get(session_id).cloned())
        .context("no page is open; begin with action open")
}

fn take(session_id: &str) -> Option<Arc<Active>> {
    locked(SESSIONS.get()?).remove(session_id)
}

/// End a session's browser, when the session closes or has been idle for long.
pub(crate) fn forget_session(session_id: &str) {
    let Some(active) = take(session_id) else { return };
    // Asked to, a browser ends in order. Without a runtime to ask on, the drop
    // kills it.
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move { active.browser.close().await });
    }
}

/// Close and reap every open browser session concurrently before `exit`/`exec`.
pub(crate) async fn shutdown_all() {
    let Some(sessions) = SESSIONS.get() else { return };
    let drained: Vec<Arc<Active>> = locked(sessions).drain().map(|(_, active)| active).collect();
    if drained.is_empty() {
        return;
    }
    let closes = drained.into_iter().map(|active| async move {
        drop(tokio::time::timeout(Duration::from_millis(1500), active.browser.close()).await);
    });
    futures::future::join_all(closes).await;
}

#[async_trait]
impl Tool for BrowserTool {
    fn name(&self) -> &str {
        "browser"
    }

    fn description(&self) -> &str {
        "Open web pages in a real browser: read, click, type."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::process().union(ToolEffects::network())
    }

    /// Looking at a page that is open changes nothing.
    fn effects_for_input(&self, input: &Value) -> ToolEffects {
        match input.get("action").and_then(Value::as_str) {
            Some("look" | "wait" | "screenshot" | "messages") => ToolEffects::read(),
            _ => self.effects(),
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["open", "look", "click", "type", "press", "select", "scroll", "wait", "evaluate", "screenshot", "messages", "back", "close"],
                    "description": "open shows the page as text with marks such as [e12]; the actions after it show what changed. messages: the page's console and errors."
                },
                "url": {"type": "string", "description": "For open: a web address, localhost:3000 or file:///path."},
                "target": {"type": "string", "description": "A mark such as e12, or a CSS selector. look and screenshot then show only that part."},
                "text": {"type": "string", "description": "For type, the option for select, or the text wait waits for."},
                "key": {"type": "string", "description": "For press: Enter, Escape, ArrowDown, Control+A."},
                "script": {"type": "string", "description": "For evaluate: JavaScript run in the page; await works, and the last value is the answer."},
                "to": {"type": "string", "enum": ["up", "down", "top", "bottom"], "description": "For scroll without target, default down."},
                "keep": {"type": "boolean", "description": "For type: write after the text that is there."},
                "submit": {"type": "boolean", "description": "For type: press Enter afterwards."},
                "gone": {"type": "boolean", "description": "For wait: until it is no longer there."},
                "full_page": {"type": "boolean", "description": "For screenshot."},
                "size": {"type": "string", "description": "For open: the window, such as 390x844."},
                "visible": {"type": "boolean", "description": "For open: show the window, so that the user can take part, for example to sign in."},
                "accept_dialogs": {"type": "boolean", "description": "Answer confirm and prompt dialogs with OK; they are dismissed by default."},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT, "description": "Seconds to wait for the page, default 15."}
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let input: Input =
            serde_json::from_value(input).map_err(|error| anyhow::anyhow!("invalid browser arguments: {error}"))?;
        let cancelled = async {
            match ctx.graceful_shutdown_signal.as_ref() {
                Some(signal) => signal.notified().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            answer = act(&input, &ctx) => answer,
            () = cancelled => bail!("cancelled; the page stays as it is"),
        }
    }
}

async fn act(input: &Input, ctx: &ToolContext) -> Result<ToolOutput> {
    let wait = Duration::from_secs(input.timeout_secs.unwrap_or(DEFAULT_WAIT).clamp(1, MAX_WAIT));
    if input.action == Action::Close {
        take(&ctx.session_id).context("no page is open")?.browser.close().await;
        return Ok(ToolOutput::new("Closed."));
    }
    let active = if input.action == Action::Open {
        ready(input, ctx).await?
    } else {
        active(&ctx.session_id)?
    };
    let browser = &active.browser;
    browser.accept_dialogs(input.accept_dialogs);
    let said = match input.action {
        Action::Open => {
            if let Some(size) = &input.size {
                let (width, height) = window(size)?;
                browser.resize(width, height).await?;
            }
            let url = address(input.url.as_deref().context("url is required for open")?, ctx)?;
            // Whatever it shows next is new.
            *locked(&active.seen) = Outline::default();
            let loaded = browser.open(&url, wait).await?;
            if loaded {
                "Opened."
            } else {
                "Opened, and still loading."
            }
            .to_string()
        }
        Action::Back => {
            *locked(&active.seen) = Outline::default();
            browser.back(wait).await?;
            "Went back.".to_string()
        }
        Action::Look => {
            let target = input.target.as_deref();
            let page = browser.look(target, PAGE_CHARS).await?;
            let shown = whole(&page);
            if target.is_none() {
                *locked(&active.seen) = page;
            }
            return Ok(ToolOutput::new(shown));
        }
        Action::Click => {
            let target = input.target()?;
            browser.click(target).await?;
            format!("Clicked {target}.")
        }
        Action::Type => {
            browser.type_text(input.target()?, input.text()?, input.keep).await?;
            if input.submit {
                browser.press("Enter").await?;
            }
            "Typed.".to_string()
        }
        Action::Press => {
            let key = input.key.as_deref().context("key is required")?;
            browser.press(key).await?;
            format!("Pressed {key}.")
        }
        Action::Select => {
            let chosen = browser.select(input.target()?, input.text()?).await?;
            format!("Chose \"{chosen}\".")
        }
        Action::Scroll => {
            let to = match input.to {
                To::Up => Scroll::Up,
                To::Down => Scroll::Down,
                To::Top => Scroll::Top,
                To::Bottom => Scroll::Bottom,
            };
            let seen = browser.scroll(input.target.as_deref(), to).await?;
            format!("Scrolled. {seen}")
        }
        Action::Wait => {
            let (target, text) = (input.target.as_deref(), input.text.as_deref());
            let wanted = target.or(text).context("target or text is required for wait")?;
            let found = browser
                .wait_for(target.filter(|_| text.is_none()), text, input.gone, wait)
                .await?;
            let what = if input.gone { "gone" } else { "there" };
            if found {
                format!("\"{wanted}\" is {what}.")
            } else {
                format!("\"{wanted}\" was not {what} after {} seconds.", wait.as_secs())
            }
        }
        Action::Evaluate => {
            let script = input.script.as_deref().context("script is required for evaluate")?;
            clipped(&browser.evaluate(script, wait).await?, VALUE_CHARS)
        }
        Action::Screenshot => {
            let picture = browser.picture(input.target.as_deref(), input.full_page).await?;
            let page = locked(&active.seen).clone();
            let output = ToolOutput::new(format!("Picture of {}", place(&page)));
            return Ok(output.with_labeled_image("image/png", picture, page.url));
        }
        Action::Messages => {
            let messages = browser.take_messages();
            let lines: Vec<String> = messages
                .iter()
                .map(|message| format!("{}: {}", message.level, message.text))
                .collect();
            let none = "No new messages.".to_string();
            return Ok(ToolOutput::new(if lines.is_empty() { none } else { lines.join("\n") }));
        }
        Action::Close => return Ok(ToolOutput::new("Closed.")),
    };
    browser.settle(wait).await?;
    Ok(ToolOutput::new(after(&active, said).await))
}

/// The session's browser, started when there is none that fits.
async fn ready(input: &Input, ctx: &ToolContext) -> Result<Arc<Active>> {
    if crate::sandbox::enabled() {
        bail!("`[sandbox]` is on, and a browser cannot be confined to the workspace, so none was started");
    }
    if let Ok(active) = active(&ctx.session_id)
        && active.browser.gone().is_none()
        && (active.visible || !input.visible)
    {
        return Ok(active);
    }
    let named = crate::config::config().browser.path.trim();
    let program = if named.is_empty() {
        horon_agent_browser::find().context(
            "no browser was found; install Chrome, Chromium, Edge or Brave, or name its program in `[browser] path`",
        )?
    } else {
        PathBuf::from(named)
    };
    if let Some(old) = take(&ctx.session_id) {
        old.browser.close().await;
    }
    let browser = Browser::start(&program, input.visible).await?;
    let resources = register(&ctx.session_id, browser.pid(), ToolProcessKind::Browser, browser.name());
    let active = Arc::new(Active {
        browser,
        visible: input.visible,
        seen: Mutex::default(),
        _resources: resources,
    });
    locked(SESSIONS.get_or_init(Mutex::default)).insert(ctx.session_id.clone(), Arc::clone(&active));
    Ok(active)
}

/// What an action led to: what the browser noticed, and the page or its changes.
async fn after(active: &Active, said: String) -> String {
    let mut text = said;
    for news in active.browser.take_news() {
        text.push_str(&format!("\n{news}"));
    }
    let errors = active.browser.take_errors();
    for error in errors.iter().take(ERRORS) {
        text.push_str(&format!(
            "\nThe page reported an error: {}",
            clipped(error, ERROR_CHARS)
        ));
    }
    if errors.len() > ERRORS {
        text.push_str(&format!("\nand {} more; messages shows them", errors.len() - ERRORS));
    }
    let page = match active.browser.look(None, PAGE_CHARS).await {
        Ok(page) => page,
        Err(error) => return format!("{text}\nThe page cannot be read: {error:#}"),
    };
    let before = std::mem::replace(&mut *locked(&active.seen), page.clone());
    let without_fragment = |url: &str| url.split('#').next().unwrap_or(url).to_string();
    let same = without_fragment(&before.url) == without_fragment(&page.url);
    match changes(&before.text, &page.text).filter(|_| same) {
        Some(changed) if changed.is_empty() => text.push_str("\nThe page looks the same."),
        Some(changed) => {
            if before.title != page.title || before.url != page.url {
                text.push_str(&format!("\nIt is now {}", place(&page)));
            }
            text.push_str(&format!("\nChanged:\n{changed}"));
        }
        None => text.push_str(&format!("\n\n{}", whole(&page))),
    }
    text
}

fn place(page: &Outline) -> String {
    if page.title.trim().is_empty() {
        page.url.clone()
    } else {
        format!("{} ({})", page.title.trim(), page.url)
    }
}

fn whole(page: &Outline) -> String {
    let text = if page.text.is_empty() {
        "The page shows no text."
    } else {
        &page.text
    };
    let more = match page.dropped {
        0 => String::new(),
        dropped => format!("\n… and {dropped} more lines; look with a target shows one part"),
    };
    format!("{}\n\n{text}{more}", place(page))
}

/// The lines that went and came, or `None` when the page is shorter than those.
fn changes(before: &str, now: &str) -> Option<String> {
    if before.is_empty() && !now.is_empty() {
        return None;
    }
    let diff = TextDiff::from_lines(before, now);
    let mut text = String::new();
    for change in diff.iter_all_changes() {
        let sign = match change.tag() {
            ChangeTag::Equal => continue,
            ChangeTag::Delete => '-',
            ChangeTag::Insert => '+',
        };
        text.push_str(&format!("{sign} {}\n", change.value().trim_end_matches('\n')));
    }
    let text = text.trim_end().to_string();
    (text.len() <= now.len().max(200)).then_some(text)
}

/// The address a person means: `localhost:3000` is a server on this machine, and
/// a name alone is a site.
fn address(wanted: &str, ctx: &ToolContext) -> Result<String> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        bail!("url is required for open");
    }
    if let Some(path) = wanted.strip_prefix("file://") {
        // The path is checked as it is written here, so it must be the one opened.
        if path.contains('%') {
            bail!("write the path as it is, without % escapes");
        }
        let url = url::Url::parse(wanted).context("that is not a file address")?;
        let Ok(path) = url.to_file_path() else {
            bail!("{wanted} names no file of this machine");
        };
        super::path_policy::enforce_path("browser", &path, ctx)?;
        super::path_policy::refuse_special_file(&path)?;
        return Ok(url.into());
    }
    if wanted == "about:blank" {
        return Ok(wanted.to_string());
    }
    if wanted.get(..7).is_some_and(|head| head.eq_ignore_ascii_case("http://"))
        || wanted
            .get(..8)
            .is_some_and(|head| head.eq_ignore_ascii_case("https://"))
    {
        let parsed = url::Url::parse(wanted).context("that is not a valid http(s) address")?;
        if parsed.host().is_none() {
            bail!("{wanted:?} is missing a host");
        }
        return Ok(wanted.to_string());
    }
    let host = wanted.split(['/', '?', '#']).next().unwrap_or(wanted);
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !host.ends_with(']') => (name, Some(port)),
        _ => (host, None),
    };
    let a_port = |port: &str| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
    if wanted.contains("://") || name.is_empty() || !port.is_none_or(a_port) {
        bail!("{wanted:?} cannot be opened; use an http, https or file address");
    }
    let numbers = name.starts_with('[') || name.parse::<std::net::Ipv4Addr>().is_ok();
    let own = numbers || name == "localhost" || name.ends_with(".localhost") || !name.contains('.');
    let built = format!("{}://{wanted}", if own { "http" } else { "https" });
    let parsed = url::Url::parse(&built).context("that is not a valid http(s) address")?;
    if parsed.host().is_none() {
        bail!("{wanted:?} is missing a host");
    }
    Ok(built)
}

/// `390x844`.
fn window(size: &str) -> Result<(u32, u32)> {
    let sides = size.trim().split_once(['x', 'X']);
    let sides = sides.map(|(width, height)| (width.trim().parse(), height.trim().parse()));
    match sides {
        Some((Ok(width @ 100..=4000), Ok(height @ 100..=4000))) => Ok((width, height)),
        _ => bail!("size is width x height in pixels, such as 390x844, each from 100 to 4000"),
    }
}

fn clipped(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;
