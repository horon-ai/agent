//! `debug`: run a program under a real debugger.
//!
//! [`horon_agent_dap`] speaks to the debugger. This tool keeps one program per
//! session, applies the limits a shell command has, and renders each stop so
//! that one answer shows what a model would otherwise ask for in four calls:
//! the place with its source, the exception, the variables and the callers.

use super::{Tool, ToolContext, ToolEffects, ToolOutput};
use crate::session_processes::{ProcessTicket, ToolProcessKind, register};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use horon_agent_dap::{Adapter, Breakpoint, Frame, Place, Session, Start, State, Stop, Variable};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Seconds a call waits for the program to stop.
const DEFAULT_WAIT: u64 = 30;
const MAX_WAIT: u64 = 300;
/// Callers and variables a stop shows; `stack` and `variables` show more.
const STOP_FRAMES: usize = 5;
const STOP_VARIABLES: usize = 15;
const FRAMES: usize = 50;
const VARIABLES: usize = 100;
const VALUE_CHARS: usize = 200;
/// Source lines on each side of the current one.
const SOURCE_AROUND: usize = 2;

pub(crate) fn enabled() -> bool {
    crate::config::config().tools.debug
}

pub struct DebugTool;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Start,
    Attach,
    Breakpoints,
    Continue,
    Step,
    Pause,
    Stack,
    Variables,
    Evaluate,
    Threads,
    Output,
    Stop,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    #[default]
    Over,
    Into,
    Out,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(rename = "intent", default)]
    _intent: Option<String>,
    #[serde(rename = "accept_large_output", default)]
    _accept_large_output: Option<bool>,
    action: Action,
    program: Option<String>,
    module: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    stop_on_entry: bool,
    pid: Option<u32>,
    adapter: Option<String>,
    #[serde(default)]
    breakpoints: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    step: Step,
    expression: Option<String>,
    #[serde(default)]
    frame: usize,
    thread: Option<i64>,
    timeout_secs: Option<u64>,
}

/// The program one session debugs.
struct Active {
    session: Session,
    /// Paths inside it are shown relative to it, and only their text is read.
    base: PathBuf,
    _resources: ProcessTicket,
}

// Lookups must not build a registry for the sessions that never debug.
static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Active>>>> = OnceLock::new();

fn lock(sessions: &Mutex<HashMap<String, Arc<Active>>>) -> MutexGuard<'_, HashMap<String, Arc<Active>>> {
    sessions.lock().unwrap_or_else(PoisonError::into_inner)
}

fn active(session_id: &str) -> Result<Arc<Active>> {
    SESSIONS
        .get()
        .and_then(|sessions| lock(sessions).get(session_id).cloned())
        .context("nothing is being debugged; begin with action start or attach")
}

/// The real path as debuggers read it: without the `\\?\` Windows puts before one.
fn canonical(path: &Path) -> Result<PathBuf> {
    let real = std::fs::canonicalize(path).with_context(|| format!("cannot open {}", path.display()))?;
    let plain = real.to_str().and_then(|text| text.strip_prefix(r"\\?\"));
    Ok(match plain {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => real,
    })
}

fn take(session_id: &str) -> Option<Arc<Active>> {
    lock(SESSIONS.get()?).remove(session_id)
}

/// End what a session debugs, when it closes or has been idle for long.
pub(crate) fn forget_session(session_id: &str) {
    let Some(active) = take(session_id) else { return };
    // Asked to, a debugger stops the program with it. Without a runtime to ask
    // on, the drop kills the debugger, and the program loses it.
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move { active.session.stop().await });
    }
}

/// Stop and reap every active debugger session concurrently before `exit`/`exec`.
pub(crate) async fn shutdown_all() {
    let Some(sessions) = SESSIONS.get() else { return };
    let drained: Vec<Arc<Active>> = lock(sessions).drain().map(|(_, active)| active).collect();
    if drained.is_empty() {
        return;
    }
    let stops = drained.into_iter().map(|active| async move {
        drop(tokio::time::timeout(Duration::from_millis(1500), active.session.stop()).await);
    });
    futures::future::join_all(stops).await;
}

#[async_trait]
impl Tool for DebugTool {
    fn name(&self) -> &str {
        "debug"
    }

    fn description(&self) -> &str {
        "Run a program under a debugger: lldb, gdb, debugpy or Delve."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::process()
            .union(ToolEffects::write())
            .union(ToolEffects::network())
    }

    /// Looking at a stopped program changes nothing. Everything else runs code
    /// of the program, or an expression, which can do whatever a command can.
    fn effects_for_input(&self, input: &Value) -> ToolEffects {
        match input.get("action").and_then(Value::as_str) {
            Some("stack" | "variables" | "threads" | "output") => ToolEffects::read(),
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
                    "enum": ["start", "attach", "breakpoints", "continue", "step", "pause", "stack", "variables", "evaluate", "threads", "output", "stop"],
                    "description": "start, attach, continue, step and pause wait for a stop and show its place, variables and callers."
                },
                "program": {"type": "string", "description": "For start: an executable built with debug info, a .py file, or a .go file or package folder."},
                "module": {"type": "string", "description": "For start: a Python module instead of a program, such as pytest."},
                "args": {"type": "array", "items": {"type": "string"}},
                "cwd": {"type": "string"},
                "env": {"type": "array", "items": {"type": "string"}, "description": "NAME=value entries."},
                "stop_on_entry": {"type": "boolean"},
                "pid": {"type": "integer", "description": "For attach."},
                "adapter": {"type": "string", "enum": ["lldb", "gdb", "python", "go"], "description": "Chosen from the program by default."},
                "breakpoints": {"type": "array", "items": {"type": "string"}, "description": "To set, with start, attach or breakpoints: path:line or a function name, then optionally ` if <condition>`."},
                "remove": {"type": "array", "items": {"type": "string"}, "description": "Breakpoints to remove."},
                "step": {"type": "string", "enum": ["over", "into", "out"], "description": "Default over."},
                "expression": {"type": "string", "description": "For evaluate, in the program's language."},
                "frame": {"type": "integer", "minimum": 0, "description": "For variables and evaluate: position in the stack, default 0."},
                "thread": {"type": "integer"},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT, "description": "Seconds to wait for a stop, default 30."}
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("debug", &input, &ctx)?;
        let input: Input =
            serde_json::from_value(input).map_err(|error| anyhow::anyhow!("invalid debug arguments: {error}"))?;
        let wait = Duration::from_secs(input.timeout_secs.unwrap_or(DEFAULT_WAIT).clamp(1, MAX_WAIT));
        let text = match input.action {
            Action::Start | Action::Attach => return begin(input, &ctx, wait).await.map(ToolOutput::new),
            Action::Stop => {
                let ended = take(&ctx.session_id).context("nothing is being debugged")?;
                ended.session.stop().await;
                format!("Stopped.{}", output(&ended))
            }
            Action::Breakpoints => {
                let active = active(&ctx.session_id)?;
                let add = breakpoints(&input.breakpoints, &active.base)?;
                let remove = breakpoints(&input.remove, &active.base)?;
                let remove: Vec<Place> = remove.into_iter().map(|breakpoint| breakpoint.place).collect();
                if add.is_empty() && remove.is_empty() {
                    bail!("name breakpoints to set in `breakpoints` or to remove in `remove`");
                }
                let (set, removed) = (add.len(), remove.len());
                let unset = active.session.set_breakpoints(add, &remove).await?;
                format!("{set} set, {removed} removed.{}", lines(&unset))
            }
            Action::Continue | Action::Step | Action::Pause => {
                let active = active(&ctx.session_id)?;
                match (input.action, input.step) {
                    (Action::Pause, _) => active.session.pause().await?,
                    (Action::Continue, _) => active.session.resume("continue", input.thread).await?,
                    (_, Step::Over) => active.session.resume("next", input.thread).await?,
                    (_, Step::Into) => active.session.resume("stepIn", input.thread).await?,
                    (_, Step::Out) => active.session.resume("stepOut", input.thread).await?,
                }
                outcome(&active, &ctx, wait).await
            }
            Action::Stack => {
                let active = active(&ctx.session_id)?;
                let frames = active.session.stack(input.thread, FRAMES).await?;
                stack(&frames, &active.base)
            }
            Action::Variables => {
                let active = active(&ctx.session_id)?;
                let mut text = String::new();
                for (scope, variables) in active.session.variables(input.frame).await? {
                    text.push_str(&format!("{scope}:{}\n", list(&variables, VARIABLES)));
                }
                if text.is_empty() {
                    "No variables.".to_string()
                } else {
                    text
                }
            }
            Action::Evaluate => {
                let active = active(&ctx.session_id)?;
                let expression = input.expression.as_deref().map_or("", str::trim);
                if expression.is_empty() {
                    bail!("expression is required for evaluate");
                }
                let (value, parts) = active.session.evaluate(expression, input.frame).await?;
                format!("{}{}{}", shown(&value), list(&parts, VARIABLES), output(&active))
            }
            Action::Threads => {
                let threads = active(&ctx.session_id)?.session.threads().await?;
                let threads: Vec<String> = threads.iter().map(|(id, name)| format!("{id} {name}")).collect();
                threads.join("\n")
            }
            Action::Output => {
                let active = active(&ctx.session_id)?;
                let printed = output(&active);
                if printed.is_empty() {
                    "No new output.".to_string()
                } else {
                    printed
                }
            }
        };
        Ok(ToolOutput::new(text.trim().to_string()))
    }
}

/// Start or attach, and wait for the first stop.
async fn begin(input: Input, ctx: &ToolContext, wait: Duration) -> Result<String> {
    let root = match &ctx.working_dir {
        Some(folder) => folder.clone(),
        None => std::env::current_dir().context("the debugger needs a working directory")?,
    };
    let base = canonical(&root)?;
    let cwd = match &input.cwd {
        Some(folder) => canonical(&base.join(folder))?,
        None => base.clone(),
    };
    let start = if input.action == Action::Attach {
        if crate::sandbox::enabled() {
            // The program runs already, outside the limits of this session.
            bail!("`[sandbox]` is on, so the debugger cannot take over a running program; use start");
        }
        let pid = input.pid.filter(|pid| *pid > 0).context("pid is required for attach")?;
        Start::Attach { pid, cwd }
    } else {
        launch(&input, cwd)?
    };
    let label = match &start {
        Start::Launch {
            program,
            module,
            args,
            cwd,
            ..
        } => {
            let program = program.as_deref().map(Path::to_string_lossy);
            let named = program.as_deref().or(module.as_deref()).unwrap_or("");
            let line = command_line(named, args);
            // A program is not safer to start because a debugger watches it.
            if let Some(refusal) = super::bash::monitored_command_refusal(&line, Some(cwd.clone())) {
                bail!("The debugger did not start it. {refusal}");
            }
            line
        }
        Start::Attach { pid, .. } => format!("pid {pid}"),
    };
    let wanted = breakpoints(&input.breakpoints, &base)?;
    let limits = crate::sandbox::limits(&ctx.session_id, ctx.working_dir.as_deref())?;
    let confine = |command| {
        let mut command = crate::sandbox::apply(command, limits.as_ref())?;
        super::bash::set_child_environment(&mut command);
        Ok(command)
    };
    let adapter = Adapter::find(input.adapter.as_deref(), &start, &confine).await?;

    // One program at a time. The old one goes only now, when nothing above can
    // refuse the new one any more.
    if let Some(old) = take(&ctx.session_id) {
        old.session.stop().await;
    }
    let (session, unset) = Session::start(adapter, &start, wanted, &confine).await?;
    let resources = register(&ctx.session_id, session.pid(), ToolProcessKind::Debug, &label);
    let active = Arc::new(Active {
        session,
        base,
        _resources: resources,
    });
    lock(SESSIONS.get_or_init(Mutex::default)).insert(ctx.session_id.clone(), Arc::clone(&active));
    let stop = outcome(&active, ctx, wait).await;
    Ok(format!(
        "{} runs {label}.{}\n{stop}",
        active.session.adapter(),
        lines(&unset)
    ))
}

fn launch(input: &Input, cwd: PathBuf) -> Result<Start> {
    let program = match (&input.program, &input.module) {
        (Some(_), Some(_)) => bail!("name a program or a module, not both"),
        (None, None) => bail!("program or module is required for start"),
        (None, Some(_)) => None,
        (Some(program), None) => {
            let path = cwd.join(program);
            if !path.exists() {
                bail!("File not found: {}", path.display());
            }
            Some(path)
        }
    };
    let mut env = BTreeMap::new();
    for entry in &input.env {
        let (name, value) = entry
            .split_once('=')
            .with_context(|| format!("env entries are NAME=value, not {entry:?}"))?;
        env.insert(name.to_string(), value.to_string());
    }
    Ok(Start::Launch {
        program,
        module: input.module.clone(),
        args: input.args.clone(),
        cwd,
        env,
        stop_on_entry: input.stop_on_entry,
    })
}

/// `src/a.py:12`, `total` or `src/a.py:12 if n == 3`.
fn breakpoints(wanted: &[String], base: &Path) -> Result<Vec<Breakpoint>> {
    let parse = |wanted: &String| {
        let (place, condition) = match wanted.split_once(" if ") {
            Some((place, condition)) => (place.trim(), Some(condition.trim().to_string())),
            None => (wanted.trim(), None),
        };
        // `Type::method` and `C:\a.rs` have colons too; only a number is a line.
        let line = place
            .rsplit_once(':')
            .and_then(|(path, line)| match line.parse::<u32>() {
                Ok(line) => Some((path, line)),
                Err(_) => None,
            });
        let place = match line {
            Some((path, line)) if line > 0 && !path.is_empty() => {
                let path = base.join(path);
                Place::Line {
                    path: canonical(&path)?,
                    line,
                }
            }
            Some(_) => bail!("{wanted:?} names no line of a file"),
            None if place.is_empty() => bail!("a breakpoint is path:line or a function name"),
            None => Place::Function(place.to_string()),
        };
        Ok(Breakpoint { place, condition })
    };
    wanted.iter().map(parse).collect()
}

/// The command as a shell would take it, for the check of what it destroys.
fn command_line(program: &str, args: &[String]) -> String {
    let quoted = |word: &str| {
        let plain = |c: char| c.is_alphanumeric() || "-_./=:,+@%\\".contains(c);
        if !word.is_empty() && word.chars().all(plain) {
            word.to_string()
        } else {
            format!("'{}'", word.replace('\'', r"'\''"))
        }
    };
    let words = std::iter::once(program).chain(args.iter().map(String::as_str));
    words.map(quoted).collect::<Vec<_>>().join(" ")
}

/// Wait for a stop and show it, or say what the program is doing instead.
async fn outcome(active: &Active, ctx: &ToolContext, wait: Duration) -> String {
    let cancelled = async {
        match ctx.graceful_shutdown_signal.as_ref() {
            Some(signal) => signal.notified().await,
            None => std::future::pending().await,
        }
    };
    let mut state = tokio::select! {
        state = active.session.settle(wait) => state,
        () = cancelled => active.session.state(),
    };
    if matches!(state, State::Ended { .. } | State::Lost(_)) {
        take(&ctx.session_id);
        // The exit code and the last output may come after the end is told, and
        // a debugger sends everything before it says goodbye.
        active.session.stop().await;
        state = active.session.state();
    }
    let text = match state {
        State::Running => "Still running. Wait on with continue, or interrupt it with pause.".to_string(),
        State::Ended { exit_code } => {
            let code = exit_code.map_or(String::new(), |code| format!(" with exit code {code}"));
            format!("The program ended{code}.")
        }
        State::Lost(why) => format!("{} is gone: {why}", active.session.adapter()),
        State::Stopped(stop) => stopped(active, ctx, &stop).await,
    };
    format!("{}{}", text.trim_end(), output(active))
}

async fn stopped(active: &Active, ctx: &ToolContext, stop: &Stop) -> String {
    let told = match stop.reason.as_str() {
        "exception" => active
            .session
            .exception(stop.thread)
            .await
            .or_else(|| stop.text.clone()),
        _ => None,
    };
    let mut text = format!("Stopped: {}", stop.reason);
    if let Some(told) = told {
        text.push_str(&format!(", {}", clipped(&told, 1000)));
    }
    let frames = match active.session.stack(Some(stop.thread), STOP_FRAMES).await {
        Ok(frames) => frames,
        Err(error) => return format!("{text}\nThe stack cannot be read: {error:#}"),
    };
    let Some(top) = frames.first() else { return text };
    text.push_str(&format!(" at {}\n", place(top, &active.base)));
    text.push_str(&source(top.path.as_deref(), top.line, &active.base, ctx));
    // The first scope holds the locals. A program without debug info has none.
    if let Ok(scopes) = active.session.variables(0).await
        && let Some((scope, variables)) = scopes.first()
        && !variables.is_empty()
    {
        text.push_str(&format!("{scope}:{}\n", list(variables, STOP_VARIABLES)));
    }
    if frames.len() > 1 {
        text.push_str(&format!("Called from:\n{}\n", stack(&frames[1..], &active.base)));
    }
    text
}

fn place(frame: &Frame, base: &Path) -> String {
    match &frame.path {
        Some(path) => format!(
            "{}:{} in {}",
            super::lsp::display_path(path, base),
            frame.line,
            frame.name
        ),
        None => frame.name.clone(),
    }
}

fn stack(frames: &[Frame], base: &Path) -> String {
    let frames: Vec<String> = frames.iter().map(|frame| format!("  {}", place(frame, base))).collect();
    frames.join("\n")
}

/// The lines around a frame. Only a regular, unrestricted workspace file is
/// opened: the path comes from the debuggee, which could stop inside a
/// `[tools] restricted_paths` or session-denied file.
fn source(frame_path: Option<&Path>, frame_line: u32, base: &Path, ctx: &ToolContext) -> String {
    let current = usize::try_from(frame_line).unwrap_or(0);
    let path = match frame_path.map(canonical) {
        Some(Ok(path)) if current > 0 && path.starts_with(base) => path,
        _ => return String::new(),
    };
    if super::path_policy::refuse_special_file(&path).is_err()
        || super::path_policy::enforce_path("read", &path, ctx).is_err()
        || crate::approval_grants::restricted_path_match(&path, Some(base)).is_some()
    {
        return String::new();
    }
    // A source that was moved or is not text leaves the place without lines.
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let first = current.saturating_sub(SOURCE_AROUND).max(1);
    let mut shown = String::new();
    for (index, line) in text
        .lines()
        .enumerate()
        .skip(first - 1)
        .take(current + SOURCE_AROUND + 1 - first)
    {
        let mark = if index + 1 == current { '>' } else { ' ' };
        shown.push_str(&format!("{mark}{:>5}  {}\n", index + 1, clipped(line, VALUE_CHARS)));
    }
    shown
}

fn shown(variable: &Variable) -> String {
    let value = clipped(&variable.value, VALUE_CHARS);
    match variable.kind.as_deref().filter(|kind| !kind.is_empty()) {
        Some(kind) => format!("{}: {} = {value}", variable.name, clipped(kind, 80)),
        None => format!("{} = {value}", variable.name),
    }
}

fn list(variables: &[Variable], limit: usize) -> String {
    let mut text = String::new();
    for variable in variables.iter().take(limit) {
        text.push_str(&format!("\n  {}", shown(variable)));
    }
    if variables.len() > limit {
        text.push_str(&format!("\n  and {} more", variables.len() - limit));
    }
    text
}

fn lines(notes: &[String]) -> String {
    notes.iter().map(|note| format!("\n{note}")).collect()
}

/// What the program printed since the last call.
fn output(active: &Active) -> String {
    let (printed, lost) = active.session.take_output();
    if printed.trim().is_empty() {
        return String::new();
    }
    let lost = if lost { " (the start was dropped)" } else { "" };
    format!("\nIt printed{lost}:\n{}", printed.trim_end())
}

fn clipped(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
#[path = "debug_tests.rs"]
mod tests;
