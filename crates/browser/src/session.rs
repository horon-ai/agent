//! One browser and the page it shows.

use crate::keys;
use crate::wire::{self, Listener, Process};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

/// What runs inside the page. See the file itself.
const PAGE: &str = include_str!("page.js");
/// How long the browser may take to start, or to answer one question.
const ANSWER: Duration = Duration::from_secs(20);
/// How long a browser that was told to end may take before it is killed.
const FAREWELL: Duration = Duration::from_secs(3);
/// A page that takes longer than this for nothing at all is stuck.
const STUCK: Duration = Duration::from_secs(3);
/// A page that has not changed for this long is done with what was asked of it.
const QUIET: Duration = Duration::from_millis(100);
/// How long a page that never stops changing is waited for.
const RESTLESS: Duration = Duration::from_secs(2);
/// How long the requests an action started are waited for.
const REQUESTS: Duration = Duration::from_secs(3);
/// The window of a page nobody looks at.
const WINDOW: (u32, u32) = (1280, 800);
/// The longest picture, in pixels.
const PICTURE_HEIGHT: f64 = 8000.0;
const MESSAGES_KEPT: usize = 200;
const MESSAGE_CHARS: usize = 1000;
/// Lines of the browser's own log kept for an error.
const NOTES_KEPT: usize = 10;

/// What the browser answers when the page went away under a question.
const MOVED: [&str; 5] = [
    "Cannot find context with specified id",
    "Cannot find default execution context",
    "Execution context was destroyed",
    "Inspected target navigated or closed",
    "Session with given id not found",
];

const LATE: &str = "the page did not answer";

/// A page as text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outline {
    pub url: String,
    pub title: String,
    /// One line per text or element, with a mark such as `[e12]` on what can be
    /// used.
    pub text: String,
    /// Lines that were over the limit.
    pub dropped: u64,
}

/// Something the page wrote to its console, or an error the browser saw in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub level: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Up,
    Down,
    Top,
    Bottom,
}

struct Page {
    /// The browser's name for this connection to it.
    session: String,
    frame: String,
    loading: bool,
    /// Counts the documents it showed.
    document: u64,
    /// Where the page script lives in the current document.
    world: Option<i64>,
    /// Requests that began since the last action.
    requests: HashSet<String>,
}

/// Why the browser refused a request.
struct Refusal(String);

type Answer = std::result::Result<Value, Refusal>;

struct Shared {
    pending: HashMap<u64, oneshot::Sender<Answer>>,
    /// The last one is the one in use: a page that opened another is behind it.
    pages: Vec<Page>,
    size: Option<(u32, u32)>,
    accept: bool,
    /// The last mark given out, in any document.
    mark: u64,
    messages: VecDeque<Message>,
    /// Errors nobody was told about yet.
    errors: Vec<String>,
    news: Vec<String>,
    notes: VecDeque<String>,
    closed: Option<String>,
}

struct Link {
    shared: Mutex<Shared>,
    changed: watch::Sender<()>,
    writer: Mutex<Option<mpsc::UnboundedSender<String>>>,
    next: AtomicU64,
}

/// A running browser. Dropping it ends the browser.
pub struct Browser {
    link: Arc<Link>,
    process: Mutex<Option<Process>>,
    pid: u32,
    name: String,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn clipped(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

fn moved(error: &anyhow::Error) -> bool {
    let said = format!("{error:#}");
    MOVED.iter().any(|sign| said.contains(sign))
}

impl Browser {
    /// Start `program` with a profile of its own, and with a window when `visible`.
    ///
    /// # Errors
    /// With the browser's own words when it cannot run.
    pub async fn start(program: &Path, visible: bool) -> Result<Self> {
        let link = Arc::new(Link {
            shared: Mutex::new(Shared {
                pending: HashMap::new(),
                pages: Vec::new(),
                size: (!visible).then_some(WINDOW),
                accept: false,
                mark: 0,
                messages: VecDeque::new(),
                errors: Vec::new(),
                news: Vec::new(),
                notes: VecDeque::new(),
                closed: None,
            }),
            changed: watch::Sender::new(()),
            writer: Mutex::new(None),
            next: AtomicU64::new(1),
        });
        let listener: Arc<dyn Listener> = Arc::clone(&link) as Arc<dyn Listener>;
        let started = wire::start(program, visible, listener).await;
        let (process, writer) = started.with_context(|| {
            let notes = link.notes();
            format!("{} did not start{notes}", program.display())
        })?;
        *locked(&link.writer) = Some(writer);
        let mut browser = Self {
            link,
            pid: process.pid,
            process: Mutex::new(Some(process)),
            name: String::new(),
        };
        let version = browser.call(None, "Browser.getVersion", json!({}), ANSWER).await?;
        browser.name = text(&version["product"]);
        // A page must not write files, whatever is pressed on it.
        browser
            .call(
                None,
                "Browser.setDownloadBehavior",
                json!({"behavior": "deny", "eventsEnabled": true}),
                ANSWER,
            )
            .await?;
        let wanted = json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true});
        browser.call(None, "Target.setAutoAttach", wanted, ANSWER).await?;
        browser
            .until(Instant::now() + ANSWER, |shared| !shared.pages.is_empty())
            .await;
        Ok(browser)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Its product name and version.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Why it can no longer be used.
    pub fn gone(&self) -> Option<String> {
        let gone = locked(&self.link.shared).closed.clone();
        gone.map(|why| format!("{why}{}", self.link.notes()))
    }

    /// End it and delete its profile.
    pub async fn close(&self) {
        let process = locked(&self.process).take();
        let Some(mut process) = process else { return };
        // One that is stuck is killed when the process is dropped.
        if self.send(None, "Browser.close", &json!({})).is_ok() {
            process.ended(FAREWELL).await;
        }
        drop(process);
        // Its pages went first, and the end of its pipe is noticed elsewhere.
        // Whoever asks in between hears why nothing is open any more.
        self.link.close("it was closed");
    }

    /// Whether questions such as `confirm` are answered with yes from now on.
    pub fn accept_dialogs(&self, accept: bool) {
        locked(&self.link.shared).accept = accept;
    }

    /// Give every page a window of this size.
    ///
    /// # Errors
    /// When the browser is gone.
    pub async fn resize(&self, width: u32, height: u32) -> Result<()> {
        let sessions: Vec<String> = {
            let mut shared = locked(&self.link.shared);
            shared.size = Some((width, height));
            shared.pages.iter().map(|page| page.session.clone()).collect()
        };
        for session in sessions {
            let (method, size) = window((width, height));
            self.call(Some(&session), method, size, ANSWER).await?;
        }
        Ok(())
    }

    /// Open `url` and wait until it is loaded; `false` when it still loads after
    /// `limit`.
    ///
    /// # Errors
    /// When the address cannot be reached.
    pub async fn open(&self, url: &str, limit: Duration) -> Result<bool> {
        if locked(&self.link.shared).pages.is_empty() {
            let made = json!({"url": "about:blank"});
            self.call(None, "Target.createTarget", made, ANSWER).await?;
            self.until(Instant::now() + ANSWER, |shared| !shared.pages.is_empty())
                .await;
        }
        self.begin();
        let mut session = self.session()?;
        let alive = json!({"expression": "1"});
        if let Err(error) = self.call(Some(&session), "Runtime.evaluate", alive, STUCK).await
            && !moved(&error)
        {
            session = self.replace(&session).await?;
        }
        let answer = match self
            .call(Some(&session), "Page.navigate", json!({"url": url}), limit)
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.to_string().starts_with(LATE) => {
                self.call(Some(&session), "Page.stopLoading", json!({}), ANSWER).await?;
                bail!("{url} did not answer within {} seconds", limit.as_secs());
            }
            Err(error) => return Err(error),
        };
        if let Some(why) = answer["errorText"].as_str().filter(|why| !why.is_empty()) {
            // A file is announced beside the answer, not before it.
            if why == "net::ERR_ABORTED" {
                self.until(Instant::now() + QUIET * 5, |shared| !shared.news.is_empty())
                    .await;
            }
            let news: String = self.take_news().iter().map(|news| format!(". {news}")).collect();
            bail!("{url} did not open: {why}{news}");
        }
        self.settle(limit).await
    }

    /// A new page in place of one whose scripts never end: no address can be
    /// opened in it any more.
    async fn replace(&self, stuck: &str) -> Result<String> {
        let target = {
            let shared = locked(&self.link.shared);
            let page = shared.pages.iter().find(|page| page.session == stuck);
            page.map(|page| page.frame.clone())
        };
        let made = json!({"url": "about:blank"});
        self.call(None, "Target.createTarget", made, ANSWER).await?;
        let another = |shared: &Shared| shared.pages.last().is_some_and(|page| page.session != stuck);
        self.until(Instant::now() + ANSWER, another).await;
        let session = self.session()?;
        if session == stuck {
            bail!("the page is stuck and no other could be opened; use close, then open");
        }
        locked(&self.link.shared).news = vec!["The page before was stuck and was closed.".to_string()];
        if let Some(target) = target {
            // It ends when it can; nobody waits for it.
            let id = self.link.next.fetch_add(1, Ordering::Relaxed);
            self.link
                .post(id, None, "Target.closeTarget", &json!({"targetId": target}));
        }
        Ok(session)
    }

    /// Go back to the page before this one.
    ///
    /// # Errors
    /// When there is none.
    pub async fn back(&self, limit: Duration) -> Result<bool> {
        let session = self.session()?;
        let history = self
            .call(Some(&session), "Page.getNavigationHistory", json!({}), ANSWER)
            .await?;
        let current = usize::try_from(history["currentIndex"].as_u64().unwrap_or(0))?;
        // Every browser starts on an empty page, which is nothing to go back to.
        let before = current.checked_sub(1).map(|before| &history["entries"][before]);
        let Some(entry) = before.filter(|entry| entry["url"] != "about:blank") else {
            bail!("there is no page to go back to");
        };
        self.begin();
        let entry = json!({"entryId": entry["id"]});
        self.call(Some(&session), "Page.navigateToHistoryEntry", entry, ANSWER)
            .await?;
        self.settle(limit).await
    }

    /// The page as text, or only what `target` holds, in about `limit` characters.
    ///
    /// # Errors
    /// When `target` is not on the page.
    pub async fn look(&self, target: Option<&str>, limit: usize) -> Result<Outline> {
        let seen = self.in_page("look", json!([target, limit]), ANSWER).await?;
        let mut shared = locked(&self.link.shared);
        shared.mark = shared.mark.max(seen["last"].as_u64().unwrap_or(0));
        Ok(Outline {
            url: text(&seen["url"]),
            title: text(&seen["title"]),
            text: text(&seen["text"]),
            dropped: seen["dropped"].as_u64().unwrap_or(0),
        })
    }

    /// Press an element, named by its mark or a CSS selector, the way a mouse does.
    ///
    /// # Errors
    /// When it cannot be reached: disabled, hidden or covered, and by what.
    pub async fn click(&self, target: &str) -> Result<()> {
        let at = self.in_page("point", json!([target]), ANSWER).await?;
        self.begin();
        let session = self.session()?;
        for (kind, button) in [
            ("mouseMoved", "none"),
            ("mousePressed", "left"),
            ("mouseReleased", "left"),
        ] {
            let count = i32::from(kind != "mouseMoved");
            let event = json!({"type": kind, "x": at["x"], "y": at["y"], "button": button, "clickCount": count});
            let done = self
                .call(Some(&session), "Input.dispatchMouseEvent", event, ANSWER)
                .await;
            // Pressing can close the page or lead away from it.
            match done {
                Err(error) if moved(&error) => break,
                done => done?,
            };
        }
        Ok(())
    }

    /// Put `text` into a field in place of what it holds, or after it with `keep`.
    ///
    /// # Errors
    /// When the element takes no text.
    pub async fn type_text(&self, target: &str, text: &str, keep: bool) -> Result<()> {
        self.begin();
        let ready = self.in_page("field", json!([target, text, keep]), ANSWER).await?;
        if ready == true {
            return Ok(());
        }
        if text.is_empty() {
            return if keep { Ok(()) } else { self.press("Delete").await };
        }
        let session = self.session()?;
        self.call(Some(&session), "Input.insertText", json!({"text": text}), ANSWER)
            .await?;
        Ok(())
    }

    /// Press a key, such as `Enter` or `Control+A`, where the caret is.
    ///
    /// # Errors
    /// When there is no such key.
    pub async fn press(&self, key: &str) -> Result<()> {
        let events = keys::press(key)?;
        self.begin();
        let session = self.session()?;
        for event in events {
            match self.call(Some(&session), "Input.dispatchKeyEvent", event, ANSWER).await {
                Err(error) if moved(&error) => break,
                done => done?,
            };
        }
        Ok(())
    }

    /// Choose an option of a list by its text or value; answers its text.
    ///
    /// # Errors
    /// When there is no such option.
    pub async fn select(&self, target: &str, option: &str) -> Result<String> {
        self.begin();
        Ok(text(&self.in_page("select", json!([target, option]), ANSWER).await?))
    }

    /// Bring `target` into view, or move most of a screen; answers how far it is.
    ///
    /// # Errors
    /// When `target` is not on the page.
    pub async fn scroll(&self, target: Option<&str>, to: Scroll) -> Result<String> {
        let to = match to {
            Scroll::Up => "up",
            Scroll::Down => "down",
            Scroll::Top => "top",
            Scroll::Bottom => "bottom",
        };
        self.begin();
        Ok(text(&self.in_page("scroll", json!([target, to]), ANSWER).await?))
    }

    /// Wait until `target` is visible or `said` can be read on the page, or until
    /// it is not with `gone`; `false` when `limit` passed first.
    ///
    /// # Errors
    /// When `target` is no selector.
    pub async fn wait_for(
        &self,
        target: Option<&str>,
        said: Option<&str>,
        gone: bool,
        limit: Duration,
    ) -> Result<bool> {
        let deadline = Instant::now() + limit;
        loop {
            match self.in_page("has", json!([target, said]), ANSWER).await {
                Ok(there) if there.as_bool() != Some(gone) => return Ok(true),
                Err(error) if !moved(&error) => return Err(error),
                Ok(_) | Err(_) => {}
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(QUIET).await;
        }
    }

    /// Run JavaScript in the page and answer its value as text. It may use
    /// `await`.
    ///
    /// # Errors
    /// With what it threw.
    pub async fn evaluate(&self, script: &str, limit: Duration) -> Result<String> {
        self.begin();
        let session = self.session()?;
        let millis = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
        let wanted = json!({"expression": script, "returnByValue": true, "awaitPromise": true,
            "replMode": true, "userGesture": true, "timeout": millis});
        let answer = match self.call(Some(&session), "Runtime.evaluate", wanted, limit).await {
            Err(error) if moved(&error) => return Ok("the page moved on".to_string()),
            answer => answer?,
        };
        if !answer["exceptionDetails"].is_null() {
            bail!("{}", thrown(&answer["exceptionDetails"]));
        }
        let result = &answer["result"];
        Ok(match &result["value"] {
            Value::Null => ["unserializableValue", "description", "subtype", "type"]
                .iter()
                .find_map(|part| result[*part].as_str())
                .unwrap_or("null")
                .to_string(),
            Value::String(said) => said.clone(),
            value if without_content(value) => format!(
                "{value}\nIt is empty, or holds what has no JSON form: an element, a Map, a Set. \
                 For those return text: `element.outerHTML`, `element.innerText` or `[...map]`."
            ),
            value => serde_json::to_string_pretty(value)?,
        })
    }

    /// A PNG picture, in base64: what the window shows, all of the page, or one
    /// element.
    ///
    /// # Errors
    /// When `target` is not on the page or not visible.
    pub async fn picture(&self, target: Option<&str>, whole: bool) -> Result<String> {
        let mut wanted = json!({"format": "png"});
        let mut area = Value::Null;
        if let Some(target) = target {
            area = self.in_page("box", json!([target]), ANSWER).await?;
        }
        let session = self.session()?;
        if whole && area.is_null() {
            let metrics = self
                .call(Some(&session), "Page.getLayoutMetrics", json!({}), ANSWER)
                .await?;
            area = metrics["cssContentSize"].clone();
        }
        if !area.is_null() {
            let height = area["height"].as_f64().unwrap_or(0.0).min(PICTURE_HEIGHT);
            wanted["clip"] =
                json!({"x": area["x"], "y": area["y"], "width": area["width"], "height": height, "scale": 1});
            wanted["captureBeyondViewport"] = json!(true);
        }
        let taken = self
            .call(Some(&session), "Page.captureScreenshot", wanted, ANSWER)
            .await?;
        Ok(text(&taken["data"]))
    }

    /// Wait until the page has done what it was asked: loaded, its requests
    /// answered and no longer changing. `false` when it still loads after `limit`.
    ///
    /// # Errors
    /// When the browser is gone.
    pub async fn settle(&self, limit: Duration) -> Result<bool> {
        let started = Instant::now();
        let (deadline, patience) = (started + limit, started + REQUESTS.min(limit));
        loop {
            let first = self.current();
            self.until(deadline, |shared| shared.pages.last().is_none_or(|page| !page.loading))
                .await;
            if locked(&self.link.shared).pages.is_empty() {
                return self
                    .gone()
                    .map_or(Ok(true), |why| Err(anyhow!("the browser is gone: {why}")));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let loaded = {
                let shared = locked(&self.link.shared);
                shared.pages.last().is_some_and(|page| !page.loading)
            };
            // One that loads for longer than this is shown as it is.
            let calm = if loaded { left.clamp(QUIET, RESTLESS) } else { QUIET };
            let quiet = json!([QUIET.as_millis(), calm.as_millis()]);
            let complete = match self.in_page("settled", quiet, calm + ANSWER).await {
                Ok(complete) => complete == true,
                Err(error) if moved(&error) && !left.is_zero() => continue,
                Err(error) => return Err(error),
            };
            let now = Instant::now();
            let (loading, busy) = {
                let shared = locked(&self.link.shared);
                let page = shared.pages.last();
                (
                    page.is_some_and(|page| page.loading),
                    page.is_some_and(|page| !page.requests.is_empty()),
                )
            };
            // It may have opened another page meanwhile, which is then the one to
            // wait for.
            let another = self.current() != first;
            if (loading || !complete || another) && now < deadline {
                continue;
            }
            if busy && now < patience {
                let answered = |shared: &Shared| {
                    shared
                        .pages
                        .last()
                        .is_none_or(|page| page.loading || page.requests.is_empty())
                };
                self.until(patience, answered).await;
                continue;
            }
            return Ok(complete && !loading);
        }
    }

    /// What the page wrote to its console since the last call.
    pub fn take_messages(&self) -> Vec<Message> {
        let mut shared = locked(&self.link.shared);
        shared.errors.clear();
        shared.messages.drain(..).collect()
    }

    /// Errors of the page that nobody was told about yet.
    pub fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut locked(&self.link.shared).errors)
    }

    /// What happened besides: questions the page asked, windows it opened.
    pub fn take_news(&self) -> Vec<String> {
        std::mem::take(&mut locked(&self.link.shared).news)
    }

    /// From here on, requests belong to the action that comes now.
    fn begin(&self) {
        if let Some(page) = locked(&self.link.shared).pages.last_mut() {
            page.requests.clear();
        }
    }

    /// The page in use, if one is open.
    fn current(&self) -> Option<String> {
        locked(&self.link.shared).pages.last().map(|page| page.session.clone())
    }

    fn session(&self) -> Result<String> {
        let shared = locked(&self.link.shared);
        match (shared.pages.last(), &shared.closed) {
            (Some(page), None) => Ok(page.session.clone()),
            (_, Some(why)) => bail!("the browser is gone: {why}{}", notes(&shared)),
            (None, None) => bail!("no page is open; use open"),
        }
    }

    /// Run one action of the page script, in whatever document is there by then.
    async fn in_page(&self, action: &str, values: Value, limit: Duration) -> Result<Value> {
        let expression = format!("horonPage({}, ...{values})", json!(action));
        let mut again = true;
        loop {
            let answer = async {
                let (session, world) = self.world().await?;
                let wanted =
                    json!({"expression": expression, "contextId": world, "returnByValue": true, "awaitPromise": true});
                let answer = self.call(Some(&session), "Runtime.evaluate", wanted, limit).await?;
                match &answer["exceptionDetails"] {
                    Value::Null => Ok(answer["result"]["value"].clone()),
                    error => bail!("the page cannot be read: {}", thrown(error)),
                }
            };
            match answer.await {
                Err(error) if again && moved(&error) => again = false,
                Err(error) if error.to_string().starts_with(LATE) => {
                    bail!("{error}; its scripts may never end, and open leaves it")
                }
                Err(error) => return Err(error),
                Ok(mut answer) => match answer["error"].as_str() {
                    Some(why) => bail!("{why}"),
                    None => return Ok(answer["ok"].take()),
                },
            }
        }
    }

    /// The place beside the page's own scripts, with the page script in it.
    async fn world(&self) -> Result<(String, i64)> {
        let session = self.session()?;
        let (frame, document, mark) = {
            let shared = locked(&self.link.shared);
            let page = shared.pages.last().context("no page is open; use open")?;
            if let Some(world) = page.world {
                return Ok((session, world));
            }
            (page.frame.clone(), page.document, shared.mark)
        };
        let made = json!({"frameId": frame, "worldName": "horon"});
        let made = self
            .call(Some(&session), "Page.createIsolatedWorld", made, ANSWER)
            .await?;
        let world = made["executionContextId"]
            .as_i64()
            .context("the page has no place for a script")?;
        let script = json!({"expression": format!("({PAGE}\n)({mark})"), "contextId": world});
        let answer = self.call(Some(&session), "Runtime.evaluate", script, ANSWER).await?;
        if !answer["exceptionDetails"].is_null() {
            bail!("the page script failed: {}", thrown(&answer["exceptionDetails"]));
        }
        let mut shared = locked(&self.link.shared);
        let page = shared.pages.iter_mut().find(|page| page.session == session);
        if let Some(page) = page.filter(|page| page.document == document) {
            page.world = Some(world);
        }
        Ok((session, world))
    }

    fn send(&self, session: Option<&str>, method: &str, params: &Value) -> Result<oneshot::Receiver<Answer>> {
        let id = self.link.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        {
            let mut shared = locked(&self.link.shared);
            if let Some(why) = &shared.closed {
                bail!("the browser is gone: {why}{}", notes(&shared));
            }
            shared.pending.insert(id, sender);
        }
        self.link.post(id, session, method, params);
        Ok(receiver)
    }

    async fn call(&self, session: Option<&str>, method: &str, params: Value, limit: Duration) -> Result<Value> {
        let answer = self.send(session, method, &params)?;
        match tokio::time::timeout(limit, answer).await {
            Ok(Ok(Ok(answer))) => Ok(answer),
            Ok(Ok(Err(Refusal(why)))) => Err(anyhow!(why)),
            Ok(Err(_)) => bail!("the browser ended{}", self.link.notes()),
            Err(_) => bail!("{LATE} within {} seconds", limit.as_secs()),
        }
    }

    /// Wait until `ready` holds or the browser is gone, at most until `deadline`.
    async fn until(&self, deadline: Instant, ready: impl Fn(&Shared) -> bool) {
        let mut changed = self.link.changed.subscribe();
        loop {
            {
                let shared = locked(&self.link.shared);
                if shared.closed.is_some() || ready(&shared) {
                    return;
                }
            }
            if !matches!(tokio::time::timeout_at(deadline, changed.changed()).await, Ok(Ok(()))) {
                return;
            }
        }
    }
}

fn window((width, height): (u32, u32)) -> (&'static str, Value) {
    let size = json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false});
    ("Emulation.setDeviceMetricsOverride", size)
}

/// What a script threw, without the calls that led there.
fn thrown(details: &Value) -> String {
    let said = [
        &details["exception"]["description"],
        &details["exception"]["value"],
        &details["text"],
    ];
    let said = said.iter().find_map(|said| said.as_str()).unwrap_or("unknown error");
    let first = said.lines().take_while(|line| !line.trim_start().starts_with("at "));
    clipped(&first.collect::<Vec<_>>().join("\n"), MESSAGE_CHARS)
}

/// One value handed to `console`.
fn logged(value: &Value) -> String {
    match &value["value"] {
        Value::Null => {
            let said = value["description"].as_str().or(value["unserializableValue"].as_str());
            said.or(value["type"].as_str()).unwrap_or("").to_string()
        }
        Value::String(said) => said.clone(),
        other => other.to_string(),
    }
}

fn notes(shared: &Shared) -> String {
    let lines: Vec<&str> = shared.notes.iter().map(String::as_str).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(". It said:\n{}", lines.join("\n"))
}

impl Shared {
    fn page(&mut self, session: &Value) -> Option<&mut Page> {
        self.pages.iter_mut().find(|page| *session == page.session)
    }

    fn say(&mut self, level: &str, said: &str) {
        let said = clipped(said.trim(), MESSAGE_CHARS);
        if level == "error" {
            self.errors.push(said.clone());
        }
        if self.messages.len() == MESSAGES_KEPT {
            self.messages.pop_front();
        }
        self.messages.push_back(Message {
            level: level.to_string(),
            text: said,
        });
    }
}

impl Link {
    fn notes(&self) -> String {
        notes(&locked(&self.shared))
    }

    /// Send without waiting. A browser that is gone says so through `close`.
    fn post(&self, id: u64, session: Option<&str>, method: &str, params: &Value) {
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        let sent = locked(&self.writer)
            .as_ref()
            .map(|writer| writer.send(message.to_string()));
        if !matches!(sent, Some(Ok(()))) {
            // The sender of the answer goes, and with it the one who waits.
            locked(&self.shared).pending.remove(&id);
        }
    }

    fn tell(&self, session: &str, method: &str, params: &Value) {
        self.post(self.next.fetch_add(1, Ordering::Relaxed), Some(session), method, params);
    }

    fn event(&self, method: &str, session: &Value, params: &Value) {
        let mut shared = locked(&self.shared);
        match method {
            "Target.attachedToTarget" => {
                let session = text(&params["sessionId"]);
                let is_page = params["targetInfo"]["type"] == "page";
                let first = shared.pages.is_empty();
                let size = shared.size;
                if is_page {
                    shared.pages.push(Page {
                        session: session.clone(),
                        // The browser gives a page and its main frame one name.
                        frame: text(&params["targetInfo"]["targetId"]),
                        loading: false,
                        document: 0,
                        world: None,
                        requests: HashSet::new(),
                    });
                }
                if is_page && !first {
                    shared
                        .news
                        .push("It opened a new page, which is the one in use now.".to_string());
                }
                drop(shared);
                if is_page {
                    for domain in ["Page.enable", "Runtime.enable", "Log.enable", "Network.enable"] {
                        self.tell(&session, domain, &json!({}));
                    }
                    if let Some(size) = size {
                        let (method, size) = window(size);
                        self.tell(&session, method, &size);
                    }
                }
                // It was held back until here, so that nothing it does is missed.
                self.tell(&session, "Runtime.runIfWaitingForDebugger", &json!({}));
            }
            "Target.detachedFromTarget" => {
                let used = shared.pages.last().map(|page| page.session.clone());
                shared.pages.retain(|page| params["sessionId"] != page.session);
                if used.is_some_and(|used| params["sessionId"] == used) {
                    let left = if shared.pages.is_empty() {
                        "The page was closed; no page is open."
                    } else {
                        "The page was closed; the one before it is in use."
                    };
                    shared.news.push(left.to_string());
                }
            }
            "Browser.downloadWillBegin" => {
                let name = clipped(&text(&params["suggestedFilename"]), 200);
                shared.news.push(format!(
                    "That is a file to download (\"{name}\"), and this browser saves none."
                ));
            }
            "Page.frameNavigated" if params["frame"]["parentId"].is_null() => {
                if let Some(page) = shared.page(session) {
                    page.frame = text(&params["frame"]["id"]);
                    page.document += 1;
                    page.world = None;
                    page.requests.clear();
                }
            }
            "Runtime.executionContextsCleared" => {
                if let Some(page) = shared.page(session) {
                    page.document += 1;
                    page.world = None;
                }
            }
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" => {
                let page = shared.page(session);
                if let Some(page) = page.filter(|page| params["frameId"] == page.frame) {
                    page.loading = method == "Page.frameStartedLoading";
                }
            }
            "Network.requestWillBeSent" => {
                let waited = matches!(params["type"].as_str(), Some("Document" | "Fetch" | "XHR" | "Script"));
                if let Some(page) = shared.page(session).filter(|_| waited) {
                    page.requests.insert(text(&params["requestId"]));
                }
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                if let (Some(page), Some(id)) = (shared.page(session), params["requestId"].as_str()) {
                    page.requests.remove(id);
                }
            }
            "Page.javascriptDialogOpening" => {
                let kind = text(&params["type"]);
                // Only these two are real questions. Leaving a page is what the
                // caller asked for.
                let asks = matches!(kind.as_str(), "confirm" | "prompt");
                let accept = !asks || shared.accept;
                let answered = if accept { "accepted" } else { "dismissed" };
                let said = clipped(&text(&params["message"]), MESSAGE_CHARS);
                shared.news.push(format!(
                    "The page showed a dialog ({kind}): \"{said}\". It was {answered}."
                ));
                drop(shared);
                let answer = json!({"accept": accept, "promptText": params["defaultPrompt"].as_str().unwrap_or("")});
                self.tell(&text(session), "Page.handleJavaScriptDialog", &answer);
            }
            "Runtime.consoleAPICalled" => {
                let level = params["type"].as_str().unwrap_or("log");
                let said: Vec<String> = params["args"].as_array().into_iter().flatten().map(logged).collect();
                shared.say(level, &said.join(" "));
            }
            "Runtime.exceptionThrown" => {
                let said = thrown(&params["exceptionDetails"]);
                shared.say("error", &said);
            }
            "Log.entryAdded" => {
                let entry = &params["entry"];
                let place = entry["url"].as_str().map_or(String::new(), |url| format!(" ({url})"));
                let said = format!("{}{place}", text(&entry["text"]));
                shared.say(entry["level"].as_str().unwrap_or("info"), &said);
            }
            _ => return,
        }
        self.changed.send_replace(());
    }
}

impl Listener for Link {
    fn receive(&self, message: &Value) {
        if let Some(id) = message["id"].as_u64() {
            let waiting = locked(&self.shared).pending.remove(&id);
            let answer = match &message["error"] {
                Value::Null => Ok(message["result"].clone()),
                error => Err(Refusal(error["message"].as_str().unwrap_or("it refused").to_string())),
            };
            if let Some(waiting) = waiting {
                // One who has given up no longer hears it.
                drop(waiting.send(answer));
            }
        } else if let Some(method) = message["method"].as_str() {
            self.event(method, &message["sessionId"], &message["params"]);
        }
    }

    fn note(&self, line: &str) {
        let mut shared = locked(&self.shared);
        if shared.notes.len() == NOTES_KEPT {
            shared.notes.pop_front();
        }
        shared.notes.push_back(clipped(line, 300));
    }

    fn close(&self, why: &str) {
        let mut shared = locked(&self.shared);
        shared.closed.get_or_insert_with(|| why.to_string());
        shared.pages.clear();
        // Whoever waits for an answer learns that none will come.
        shared.pending.clear();
        drop(shared);
        self.changed.send_replace(());
    }
}

/// Whether `value` is `{}`, or a list or object of nothing else: what elements
/// and lists of elements turn into.
fn without_content(value: &Value) -> bool {
    match value {
        Value::Object(parts) => parts.values().all(without_content),
        Value::Array(items) => !items.is_empty() && items.iter().all(without_content),
        _ => false,
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
