//! One debugger, and the program it runs.

use crate::adapter::{Adapter, Confine, Start, Wire};
use anyhow::{Context as _, Result, anyhow, bail};
use horon_agent_lsp::framing::{encode_json, read_message};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How long the debugger may take to start, or to answer one question.
const ANSWER: Duration = Duration::from_secs(20);
/// How long it may take when it compiles the program first.
const BUILD: Duration = Duration::from_secs(300);
/// How long a debugger that was told to stop may take before it is killed.
const FAREWELL: Duration = Duration::from_secs(2);
/// How long its error output is read on after it closed the connection.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// How gdb refuses what it can only do while the program is stopped.
const RUNNING: &str = "notStopped";
/// How long a step may take before the debugger is asked whether it began.
const BEGUN: Duration = Duration::from_millis(700);
/// Program output kept until somebody reads it, in bytes.
const OUTPUT_KEPT: usize = 64 * 1024;
/// Lines of the debugger's own messages kept for an error.
const NOTES_KEPT: usize = 20;

/// What the program is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Stopped(Stop),
    Ended {
        exit_code: Option<i64>,
    },
    /// The debugger went away before the program ended, and why.
    Lost(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    /// `breakpoint`, `step`, `exception`, `pause`, `entry` and others.
    pub reason: String,
    pub text: Option<String>,
    pub thread: i64,
}

/// Where a breakpoint goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Line { path: PathBuf, line: u32 },
    Function(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    pub place: Place,
    /// Stop only when this holds.
    pub condition: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub kind: Option<String>,
    /// Names its children for the debugger; 0 when it has none.
    children: i64,
}

/// Why the debugger refused a request.
struct Refusal(String);

type Answer = std::result::Result<Value, Refusal>;

struct Shared {
    state: State,
    initialized: bool,
    /// Whether the debugger has the program's process.
    began: bool,
    exit_code: Option<i64>,
    /// Whether a signal caused the last stop.
    on_signal: bool,
    pending: HashMap<i64, oneshot::Sender<Answer>>,
    output: String,
    /// Output that was dropped because nobody read it in time.
    output_lost: bool,
    notes: VecDeque<String>,
    /// Set once the debugger is gone.
    closed: Option<String>,
}

struct Link {
    shared: Mutex<Shared>,
    changed: watch::Sender<()>,
    writer: mpsc::UnboundedSender<Vec<u8>>,
}

pub struct Session {
    link: Arc<Link>,
    next: AtomicI64,
    pid: u32,
    /// Keeps the debugger adapter subtree tied to this process on Windows.
    _bound: Option<Box<dyn Send + Sync>>,
    /// Task awaiting `child.wait()` so `stop()` can await reaping before exit.
    reaper: Mutex<Option<JoinHandle<std::io::Result<std::process::ExitStatus>>>>,
    adapter: Adapter,
    attached: bool,
    capabilities: Value,
    breakpoints: tokio::sync::Mutex<Vec<Breakpoint>>,
    /// The frames of the last stop, which a caller names by position.
    frames: Mutex<Vec<Frame>>,
}

impl Session {
    /// Start or attach, with `breakpoints` in place before the program runs.
    /// `confine` gets the debugger's command, whose rights the program inherits.
    ///
    /// Returns the session and one line per breakpoint that was not set as asked.
    ///
    /// # Errors
    /// With the debugger's own words when it cannot run the program.
    pub async fn start(
        adapter: Adapter,
        start: &Start,
        breakpoints: Vec<Breakpoint>,
        confine: Confine<'_>,
    ) -> Result<(Self, Vec<String>)> {
        let mut session = connect(adapter, start, confine).await?;
        let hello = json!({
            "clientID": "horon-agent", "clientName": "Horon", "adapterID": session.adapter.name(),
            "pathFormat": "path", "linesStartAt1": true, "columnsStartAt1": true,
            "supportsVariableType": true, "supportsRunInTerminalRequest": false,
        });
        session.capabilities = session.request("initialize", hello, ANSWER).await?;

        let (command, arguments) = session.adapter.request(start);
        if session.adapter.runs_at_once(start) {
            session
                .until(ANSWER, |shared| shared.initialized || shared.closed.is_some())
                .await;
            let unset = session.configure(breakpoints).await?;
            // What it said about the breakpoints is not the program's output.
            session.take_output();
            let mut started = session.send(command, arguments)?;
            // Later versions answer this, and start the program, only once the
            // configuration is done. The others answer at once, and stop
            // listening when they are asked anything before the program runs.
            let at_once = tokio::time::timeout(BEGUN, &mut started).await;
            let answered = at_once.is_ok();
            if let Ok(answer) = at_once {
                session.accept(command, answer)?;
                session
                    .until(ANSWER, |shared| shared.began || shared.state != State::Running)
                    .await;
                if !session.link.lock().began {
                    bail!("the program did not start{}", session.notes());
                }
            }
            let done = session.send("configurationDone", json!({}))?;
            if let Ok(Ok(Err(Refusal(why)))) = tokio::time::timeout(ANSWER, done).await
                && why != RUNNING
            {
                bail!("the program did not start: {why}{}", session.notes());
            }
            if !answered {
                let answer = tokio::time::timeout(ANSWER, started).await;
                let answer = answer.map_err(|_| anyhow!("the program did not start{}", session.notes()))?;
                session.accept(command, answer)?;
            }
            return Ok((session, unset));
        }
        let limit = if session.adapter.builds(start) { BUILD } else { ANSWER };
        let mut started = session.send(command, arguments)?;
        // Some debuggers answer before they are ready for breakpoints, others
        // only after the configuration is done. Either way `initialized` comes.
        let mut answered = false;
        {
            let ready = session.until(limit, |shared| shared.initialized || shared.closed.is_some());
            tokio::pin!(ready);
            loop {
                tokio::select! {
                    answer = &mut started, if !answered => {
                        session.accept(command, answer)?;
                        answered = true;
                    }
                    () = &mut ready => break,
                }
            }
        }
        if !session.link.lock().initialized {
            bail!("{} did not get ready{}", session.adapter.name(), session.notes());
        }

        let unset = session.configure(breakpoints).await?;
        if session.can("supportsConfigurationDoneRequest") {
            session.request("configurationDone", json!({}), ANSWER).await?;
        }
        if !answered {
            let answer = tokio::time::timeout(ANSWER, started).await;
            let answer = answer.map_err(|_| anyhow!("the program did not start{}", session.notes()))?;
            session.accept(command, answer)?;
        }
        Ok((session, unset))
    }

    /// Everything the debugger should know before the program runs.
    async fn configure(&self, breakpoints: Vec<Breakpoint>) -> Result<Vec<String>> {
        let unset = self.set_breakpoints(breakpoints, &[]).await?;
        let filters: Vec<&str> = self.capabilities["exceptionBreakpointFilters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|filter| filter["default"] == json!(true))
            .filter_map(|filter| filter["filter"].as_str())
            .collect();
        self.request("setExceptionBreakpoints", json!({"filters": filters}), ANSWER)
            .await?;
        Ok(unset)
    }

    #[must_use]
    pub fn adapter(&self) -> &'static str {
        self.adapter.name()
    }

    /// The debugger's process, which leads its own group.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    #[must_use]
    pub fn state(&self) -> State {
        self.link.lock().state.clone()
    }

    /// Wait until the program stops or ends, or `limit` passes.
    ///
    /// Python's `sys.exit` is an exception nothing catches, and debugpy stops at
    /// one whose code is not zero. The program is leaving, not failing, so it is
    /// let go and its exit code is what the caller sees.
    pub async fn settle(&self, limit: Duration) -> State {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if self.adapter.may_stay_stopped() && left > BEGUN {
                self.until(BEGUN, |shared| shared.state != State::Running).await;
                self.notice_no_start().await;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.until(left, |shared| shared.state != State::Running).await;
            let state = self.state();
            let State::Stopped(stop) = &state else { return state };
            if !self.is_leaving(stop).await || self.resume("continue", Some(stop.thread)).await.is_err() {
                return self.state();
            }
        }
    }

    /// Ask a debugger whose program seems to run. Only one that is stopped
    /// lists its threads.
    async fn notice_no_start(&self) {
        if self.state() != State::Running {
            return;
        }
        let Ok(threads) = self.threads().await else { return };
        let mut shared = self.link.lock();
        if shared.state == State::Running
            && let Some((thread, _)) = threads.first()
        {
            shared.state = State::Stopped(Stop {
                reason: "still at the same place".to_string(),
                text: shared.notes.back().cloned(),
                thread: *thread,
            });
        }
    }

    async fn is_leaving(&self, stop: &Stop) -> bool {
        const EXIT: &str = "SystemExit";
        if stop.reason != "exception" {
            return false;
        }
        let told = self.exception(stop.thread).await;
        told.is_some_and(|told| told.split(':').next() == Some(EXIT))
    }

    /// Let a stopped program go on by `command`: `continue`, `next`, `stepIn` or
    /// `stepOut`. A running program is left alone.
    ///
    /// # Errors
    /// When the program has ended or the debugger refuses.
    pub async fn resume(&self, command: &str, thread: Option<i64>) -> Result<()> {
        let stop = match self.state() {
            State::Running => return Ok(()),
            State::Stopped(stop) => stop,
            State::Ended { .. } => bail!("the program has ended"),
            State::Lost(why) => bail!("{} is gone: {why}", self.adapter()),
        };
        // Before the request, so a stop that follows at once is not lost.
        self.link.lock().state = State::Running;
        let answer = self
            .request(command, json!({"threadId": thread.unwrap_or(stop.thread)}), ANSWER)
            .await;
        if let Err(error) = answer {
            let mut shared = self.link.lock();
            if shared.state == State::Running {
                shared.state = State::Stopped(stop);
            }
            return Err(error);
        }
        self.lock_frames().clear();
        Ok(())
    }

    /// Interrupt a running program; `settle` then sees the stop.
    ///
    /// # Errors
    /// When the debugger refuses.
    pub async fn pause(&self) -> Result<()> {
        if self.state() == State::Running {
            // A debugger pauses every thread; some want one of them named.
            // gdb lists none while the program runs, and does not need one.
            let threads = self.threads().await;
            let thread = threads.map_or(0, |threads| threads.first().map_or(0, |(id, _)| *id));
            self.request("pause", json!({"threadId": thread}), ANSWER).await?;
        }
        Ok(())
    }

    /// # Errors
    /// When the debugger refuses.
    pub async fn threads(&self) -> Result<Vec<(i64, String)>> {
        let answer = self.request("threads", Value::Null, ANSWER).await?;
        let threads = answer["threads"].as_array().into_iter().flatten();
        Ok(threads
            .map(|thread| (integer(&thread["id"]), text(&thread["name"])))
            .collect())
    }

    /// The innermost `limit` frames of a thread, by default the stopped one.
    ///
    /// # Errors
    /// When the program runs or has ended.
    pub async fn stack(&self, thread: Option<i64>, limit: usize) -> Result<Vec<Frame>> {
        let thread = thread.unwrap_or(self.stopped()?.thread);
        let wanted = json!({"threadId": thread, "startFrame": 0, "levels": limit});
        let answer = self.request("stackTrace", wanted, ANSWER).await?;
        let frames: Vec<Frame> = answer["stackFrames"]
            .as_array()
            .into_iter()
            .flatten()
            .take(limit)
            .map(|frame| Frame {
                id: integer(&frame["id"]),
                name: text(&frame["name"]),
                path: frame["source"]["path"].as_str().map(PathBuf::from),
                line: u32::try_from(integer(&frame["line"])).unwrap_or(0),
            })
            .collect();
        self.lock_frames().clone_from(&frames);
        Ok(frames)
    }

    /// The variables of a frame by scope, such as `Locals`. Registers and other
    /// scopes that are slow to read are left out.
    ///
    /// # Errors
    /// When the frame is unknown or the debugger refuses.
    pub async fn variables(&self, frame: usize) -> Result<Vec<(String, Vec<Variable>)>> {
        let answer = self
            .request("scopes", json!({"frameId": self.frame(frame).await?}), ANSWER)
            .await?;
        let mut scopes = Vec::new();
        for scope in answer["scopes"].as_array().into_iter().flatten() {
            let name = text(&scope["name"]);
            if scope["expensive"] == json!(true) || name.contains("Register") {
                continue;
            }
            scopes.push((name, self.children_of(integer(&scope["variablesReference"])).await?));
        }
        Ok(scopes)
    }

    /// The value of an expression in a frame, and its parts.
    ///
    /// # Errors
    /// With the debugger's message when the expression fails.
    pub async fn evaluate(&self, expression: &str, frame: usize) -> Result<(Variable, Vec<Variable>)> {
        let mut wanted = json!({"expression": expression, "context": self.adapter.evaluate_context()});
        if matches!(self.state(), State::Stopped(_)) {
            wanted["frameId"] = self.frame(frame).await?.into();
        }
        let mut answer = self.request("evaluate", wanted.clone(), ANSWER).await;
        if self.adapter.takes_commands(expression) && answer.is_err() {
            wanted["context"] = "repl".into();
            answer = self.request("evaluate", wanted.clone(), ANSWER).await;
        }
        let mut answer = answer?;
        if integer(&answer["variablesReference"]) != 0
            && let Some(command) = self.adapter.whole_value(expression)
        {
            wanted["context"] = "repl".into();
            wanted["expression"] = command.into();
            if let Ok(whole) = self.request("evaluate", wanted, ANSWER).await {
                answer["result"] = whole["result"].clone();
            }
        }
        let value = Variable {
            name: expression.to_string(),
            value: shown(
                plain_result(&text(&answer["result"])).to_string(),
                &answer["variablesReference"],
            ),
            kind: answer["type"].as_str().map(str::to_string),
            children: integer(&answer["variablesReference"]),
        };
        let parts = self.children_of(value.children).await?;
        Ok((value, parts))
    }

    /// What an exception that stopped the program says.
    pub async fn exception(&self, thread: i64) -> Option<String> {
        if !self.can("supportsExceptionInfoRequest") {
            return None;
        }
        let answer = self.request("exceptionInfo", json!({"threadId": thread}), ANSWER).await;
        let Ok(answer) = answer else { return None };
        let kind = text(&answer["exceptionId"]);
        let message = answer["details"]["message"].as_str().or(answer["description"].as_str());
        Some(message.map_or_else(|| kind.clone(), |message| format!("{kind}: {message}")))
    }

    /// Add breakpoints and remove others; one line per breakpoint that is not
    /// set where it was asked for.
    ///
    /// # Errors
    /// When the debugger refuses.
    pub async fn set_breakpoints(&self, add: Vec<Breakpoint>, remove: &[Place]) -> Result<Vec<String>> {
        let mut all = self.breakpoints.lock().await;
        let mut touched: Vec<Place> = remove.to_vec();
        touched.extend(add.iter().map(|breakpoint| breakpoint.place.clone()));
        all.retain(|breakpoint| !touched.contains(&breakpoint.place));
        all.extend(add);

        // The protocol replaces the breakpoints of a whole file.
        let mut unset = Vec::new();
        let files: std::collections::BTreeSet<&Path> = touched
            .iter()
            .filter_map(|place| match place {
                Place::Line { path, .. } => Some(path.as_path()),
                Place::Function(_) => None,
            })
            .collect();
        for file in files {
            let lines: Vec<(u32, &Option<String>)> = all
                .iter()
                .filter_map(|breakpoint| match &breakpoint.place {
                    Place::Line { path, line } if path == file => Some((*line, &breakpoint.condition)),
                    _ => None,
                })
                .collect();
            let wanted: Vec<Value> = lines
                .iter()
                .map(|(line, condition)| with_condition(json!({"line": line}), condition))
                .collect();
            let source = json!({"path": file, "name": file.file_name().map(|name| name.to_string_lossy())});
            let answer = self
                .request(
                    "setBreakpoints",
                    json!({"source": source, "breakpoints": wanted}),
                    ANSWER,
                )
                .await?;
            for ((line, _), set) in lines.iter().zip(answer["breakpoints"].as_array().into_iter().flatten()) {
                let place = format!("{}:{line}", file.display());
                let actual = integer(&set["line"]);
                if set["verified"] != json!(true) {
                    let why = set["message"].as_str().unwrap_or("the code is not loaded yet");
                    unset.push(format!("{place} is not set: {why}"));
                } else if actual != 0 && actual != i64::from(*line) {
                    unset.push(format!("{place} was set on line {actual}"));
                }
            }
        }
        if touched.iter().any(|place| matches!(place, Place::Function(_))) {
            if !self.can("supportsFunctionBreakpoints") {
                bail!(
                    "{} cannot stop at a function by name; use <file>:<line>",
                    self.adapter()
                );
            }
            let functions: Vec<(&String, &Option<String>)> = all
                .iter()
                .filter_map(|breakpoint| match &breakpoint.place {
                    Place::Function(name) => Some((name, &breakpoint.condition)),
                    Place::Line { .. } => None,
                })
                .collect();
            let wanted: Vec<Value> = functions
                .iter()
                .map(|(name, condition)| with_condition(json!({"name": name}), condition))
                .collect();
            let answer = self
                .request("setFunctionBreakpoints", json!({"breakpoints": wanted}), ANSWER)
                .await?;
            for ((name, _), set) in functions
                .iter()
                .zip(answer["breakpoints"].as_array().into_iter().flatten())
            {
                if set["verified"] != json!(true) {
                    let why = set["message"].as_str().unwrap_or("no such function is loaded yet");
                    unset.push(format!("{name} is not set: {why}"));
                }
            }
        }
        Ok(unset)
    }

    /// The program's output since the last call, and whether some was lost.
    pub fn take_output(&self) -> (String, bool) {
        let mut shared = self.link.lock();
        (
            std::mem::take(&mut shared.output),
            std::mem::take(&mut shared.output_lost),
        )
    }

    /// End the session: a launched program stops, an attached one goes on, and
    /// the adapter process group is terminated and reaped before returning.
    pub async fn stop(&self) {
        let wanted = json!({"terminateDebuggee": !self.attached});
        drop(self.request("disconnect", wanted, FAREWELL).await);
        let reaper = self.reaper.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(mut handle) = reaper {
            if tokio::time::timeout(Duration::from_millis(300), &mut handle)
                .await
                .is_err()
            {
                if self.pid != 0 {
                    horon_agent_platform::process::kill_process_group(self.pid);
                }
                drop(tokio::time::timeout(Duration::from_secs(1), handle).await);
            }
        } else if self.pid != 0 {
            horon_agent_platform::process::kill_process_group(self.pid);
        }
    }

    fn stopped(&self) -> Result<Stop> {
        match self.state() {
            State::Stopped(stop) => Ok(stop),
            State::Running => bail!("the program is running; use pause or wait for a breakpoint"),
            State::Ended { .. } => bail!("the program has ended"),
            State::Lost(why) => bail!("{} is gone: {why}", self.adapter()),
        }
    }

    /// The debugger's name for the frame at `position` of the last stack.
    async fn frame(&self, position: usize) -> Result<i64> {
        let known = self.lock_frames().get(position).map(|frame| frame.id);
        if let Some(id) = known {
            return Ok(id);
        }
        let frames = self.stack(None, position + 1).await?;
        let frame = frames.get(position);
        frame
            .map(|frame| frame.id)
            .with_context(|| format!("there is no frame {position}; the stack has {}", frames.len()))
    }

    async fn children_of(&self, reference: i64) -> Result<Vec<Variable>> {
        if reference == 0 {
            return Ok(Vec::new());
        }
        let answer = self
            .request("variables", json!({"variablesReference": reference}), ANSWER)
            .await?;
        let children = answer["variables"].as_array().into_iter().flatten();
        Ok(children
            .map(|variable| Variable {
                name: text(&variable["name"]),
                value: shown(text(&variable["value"]), &variable["variablesReference"]),
                kind: variable["type"].as_str().map(str::to_string),
                children: integer(&variable["variablesReference"]),
            })
            // debugpy groups dunder names under headings like this one.
            .filter(|variable| !variable.name.ends_with(" variables"))
            .collect())
    }

    fn can(&self, capability: &str) -> bool {
        self.capabilities[capability] == json!(true)
    }

    fn lock_frames(&self) -> MutexGuard<'_, Vec<Frame>> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, command: &str, arguments: Value) -> Result<oneshot::Receiver<Answer>> {
        let seq = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        {
            let mut shared = self.link.lock();
            if let Some(why) = &shared.closed {
                bail!("{} is gone: {why}{}", self.adapter(), notes(&shared));
            }
            shared.pending.insert(seq, sender);
        }
        let mut message = json!({"seq": seq, "type": "request", "command": command});
        if !arguments.is_null() {
            message["arguments"] = arguments;
        }
        let sent = self.link.writer.send(encode_json(&message));
        sent.map_err(|_| anyhow!("{} is gone{}", self.adapter(), self.notes()))?;
        Ok(receiver)
    }

    async fn request(&self, command: &str, arguments: Value, limit: Duration) -> Result<Value> {
        let answer = self.send(command, arguments)?;
        let answer = tokio::time::timeout(limit, answer).await;
        let answer = answer.map_err(|_| anyhow!("{} did not answer `{command}`{}", self.adapter(), self.notes()))?;
        self.accept(command, answer)
    }

    fn accept(&self, command: &str, answer: std::result::Result<Answer, oneshot::error::RecvError>) -> Result<Value> {
        match answer {
            Ok(Ok(body)) => Ok(body),
            Ok(Err(Refusal(why))) => bail!("`{command}` failed: {why}"),
            Err(_) => bail!(
                "{} ended before it answered `{command}`{}",
                self.adapter(),
                self.notes()
            ),
        }
    }

    fn notes(&self) -> String {
        notes(&self.link.lock())
    }

    /// Wait until `ready` holds, at most `limit`.
    async fn until(&self, limit: Duration, ready: impl Fn(&Shared) -> bool) {
        let mut changed = self.link.changed.subscribe();
        let deadline = Instant::now() + limit;
        while !ready(&self.link.lock()) {
            if !matches!(tokio::time::timeout_at(deadline, changed.changed()).await, Ok(Ok(()))) {
                return;
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Pid zero would name this process's own group.
        if self.pid != 0 {
            horon_agent_platform::process::kill_process_group(self.pid);
        }
    }
}

impl Link {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn receive(&self, message: &Value) {
        match message["type"].as_str() {
            Some("response") => {
                let sender = self.lock().pending.remove(&integer(&message["request_seq"]));
                if let Some(sender) = sender {
                    let answer = if message["success"] == json!(true) {
                        Ok(message["body"].clone())
                    } else {
                        Err(Refusal(failure(message)))
                    };
                    // The caller may have stopped waiting.
                    let _unheard = sender.send(answer);
                }
            }
            Some("event") => {
                self.event(text(&message["event"]).as_str(), &message["body"]);
                self.changed.send_replace(());
            }
            // A debugger may ask for a terminal or a second session.
            Some("request") => {
                let refusal = json!({
                    "seq": 0, "type": "response", "request_seq": message["seq"], "success": false,
                    "command": message["command"], "message": "not supported",
                });
                let _closed = self.writer.send(encode_json(&refusal));
            }
            _ => {}
        }
    }

    fn event(&self, name: &str, body: &Value) {
        let mut shared = self.lock();
        match name {
            "initialized" => shared.initialized = true,
            "process" => shared.began = true,
            "stopped" => {
                shared.on_signal = body["reason"] == json!("signal");
                let told = body["text"].as_str().or(body["description"].as_str());
                shared.state = State::Stopped(Stop {
                    reason: text(&body["reason"]),
                    text: told.map(str::to_string),
                    thread: integer(&body["threadId"]),
                });
            }
            "exited" => {
                // gdb says 0 when a signal ended the program.
                let told = body["exitCode"].as_i64().filter(|code| *code != 0 || !shared.on_signal);
                shared.exit_code = told;
                if let State::Ended { exit_code } = &mut shared.state {
                    *exit_code = told;
                }
            }
            "terminated" => shared.end(),
            "output" if is_debugger_talk(&text(&body["output"])) => {}
            "output" => match body["category"].as_str() {
                Some("stdout" | "stderr") => shared.print(&text(&body["output"])),
                Some("telemetry") => {}
                _ => shared.note(&text(&body["output"])),
            },
            _ => {}
        }
    }

    fn close(&self, why: String) {
        let mut shared = self.lock();
        if !matches!(shared.state, State::Ended { .. }) {
            shared.state = State::Lost(format!("{why}{}", notes(&shared)));
        }
        shared.closed = Some(why);
        shared.pending.clear();
        drop(shared);
        self.changed.send_replace(());
    }
}

impl Shared {
    fn end(&mut self) {
        self.state = State::Ended {
            exit_code: self.exit_code,
        };
    }

    fn print(&mut self, printed: &str) {
        self.output.push_str(printed);
        if self.output.len() > OUTPUT_KEPT {
            let mut cut = self.output.len() - OUTPUT_KEPT;
            while !self.output.is_char_boundary(cut) {
                cut += 1;
            }
            self.output.drain(..cut);
            self.output_lost = true;
        }
    }

    fn note(&mut self, said: &str) {
        for line in said.lines().filter(|line| !line.trim().is_empty()) {
            if self.notes.len() == NOTES_KEPT {
                self.notes.pop_front();
            }
            self.notes.push_back(line.to_string());
        }
    }
}

/// What a debugger says about its own work in the program's output: lldb-dap
/// warns when a variable is called like one of LLDB's commands, as `s`, `p` and
/// `v` are, and gdb tells where it put a breakpoint.
fn is_debugger_talk(said: &str) -> bool {
    said.starts_with("Warning: Expression '") && said.contains("both an LLDB command and variable")
        || said.starts_with("Breakpoint ") && said.contains(" at 0x") && said.contains(": file ")
}

/// gdb leaves it to the parts to say what a structure holds.
fn shown(value: String, parts: &Value) -> String {
    if value.is_empty() && integer(parts) != 0 {
        return "{…}".to_string();
    }
    value
}

/// `(int) $0 = 3` is 3: LLDB repeats the type and names the result.
///
/// A command comes back in the first line.
fn plain_result(result: &str) -> &str {
    let result = match result.split_once('\n') {
        Some((command, rest)) if command.starts_with("(lldb) ") => rest.trim_end(),
        _ => result,
    };
    let named = result
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(") $"))
        .and_then(|(_, rest)| rest.split_once(" = "));
    match named {
        Some((number, value)) if number.bytes().all(|byte| byte.is_ascii_digit()) => value,
        _ => result,
    }
}

async fn connect(adapter: Adapter, start: &Start, confine: Confine<'_>) -> Result<Session> {
    let (Start::Launch { cwd, .. } | Start::Attach { cwd, .. }) = start;
    let mut command = std::process::Command::new(&adapter.program);
    command.args(&adapter.args).current_dir(cwd);
    let listener = match adapter.wire() {
        Wire::Stdio => None,
        Wire::Dials => {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            command.arg(format!("--client-addr={}", listener.local_addr()?));
            Some(listener)
        }
    };
    command.envs(adapter.own_env(start));
    let mut command = confine(command)?;
    horon_agent_platform::process::isolate_process_group(&mut command);
    horon_agent_platform::process::hide_console_window(&mut command);
    let mut child = tokio::process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("cannot start {}", adapter.program.display()))?;
    let pid = child.id().unwrap_or(0);
    let bound = horon_agent_platform::process::try_end_with_this_process(pid);
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());

    let (writer, outbox) = mpsc::unbounded_channel();
    let link = Arc::new(Link {
        shared: Mutex::new(Shared {
            state: State::Running,
            initialized: false,
            began: false,
            exit_code: None,
            on_signal: false,
            pending: HashMap::new(),
            output: String::new(),
            output_lost: false,
            notes: VecDeque::new(),
            closed: None,
        }),
        changed: watch::Sender::new(()),
        writer,
    });
    let session = Session {
        link: Arc::clone(&link),
        next: AtomicI64::new(1),
        pid,
        _bound: bound,
        reaper: Mutex::default(),
        attached: matches!(start, Start::Attach { .. }),
        adapter,
        capabilities: Value::Null,
        breakpoints: tokio::sync::Mutex::default(),
        frames: Mutex::default(),
    };
    let said = stderr.map(|stderr| tokio::spawn(take_notes(stderr, Arc::clone(&link))));
    match listener {
        None => {
            let (stdin, stdout) = stdin.zip(stdout).context("the debugger has no input or output")?;
            tokio::spawn(write_all(stdin, outbox));
            tokio::spawn(read_all(stdout, link, said));
        }
        Some(listener) => {
            if let Some(stdout) = stdout {
                tokio::spawn(take_notes(stdout, Arc::clone(&link)));
            }
            let dialed = tokio::select! {
                dialed = tokio::time::timeout(ANSWER, listener.accept()) => dialed,
                _ended = child.wait() => bail!("{} ended before it connected{}", session.adapter(), session.notes()),
            };
            let (stream, _) = match dialed {
                Ok(dialed) => dialed?,
                Err(_) => bail!("{} did not connect{}", session.adapter(), session.notes()),
            };
            let (reader, writer) = stream.into_split();
            tokio::spawn(write_all(writer, outbox));
            tokio::spawn(read_all(reader, link, said));
        }
    }
    // Reaps it; a runtime that shuts down drops the task, which kills it, and
    // `stop()` awaits this handle so clean shutdown collects the exit status.
    let reaper = tokio::spawn(async move { child.wait().await });
    *session.reaper.lock().unwrap_or_else(PoisonError::into_inner) = Some(reaper);
    Ok(session)
}

async fn write_all(mut writer: impl AsyncWrite + Unpin, mut outbox: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(message) = outbox.recv().await {
        if writer.write_all(&message).await.is_err() || writer.flush().await.is_err() {
            // The reader sees the end too and reports it.
            return;
        }
    }
}

async fn read_all(reader: impl AsyncRead + Unpin, link: Arc<Link>, said: Option<JoinHandle<()>>) {
    let mut reader = BufReader::new(reader);
    let why = loop {
        match read_message(&mut reader).await {
            Ok(Some(body)) => match serde_json::from_slice(&body) {
                Ok(message) => link.receive(&message),
                Err(error) => break format!("it sent a message that is not JSON: {error}"),
            },
            Ok(None) => break "it closed the connection".to_string(),
            Err(error) => break error.to_string(),
        }
    };
    // Its last words explain the end. The program may hold the same pipe open
    // for longer, so they are not waited for without a limit.
    if let Some(said) = said {
        let _heard = tokio::time::timeout(LAST_WORDS, said).await;
    }
    link.close(why);
}

/// Reads to the end, so a debugger that says much never waits for a full pipe.
async fn take_notes(mut reader: impl AsyncRead + Unpin, link: Arc<Link>) {
    let mut chunk = vec![0; 4096];
    while let Ok(read @ 1..) = reader.read(&mut chunk).await {
        link.lock().note(&String::from_utf8_lossy(&chunk[..read]));
    }
}

fn notes(shared: &Shared) -> String {
    if shared.notes.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = shared.notes.iter().map(String::as_str).collect();
    format!("\nIt said:\n{}", lines.join("\n"))
}

/// The message of a refused request: `error.format` with its `{names}` filled
/// in where there is one.
fn failure(message: &Value) -> String {
    let error = &message["body"]["error"];
    let Some(format) = error["format"].as_str() else {
        return message["message"].as_str().unwrap_or("no reason given").to_string();
    };
    let empty = serde_json::Map::new();
    let variables = error["variables"].as_object().unwrap_or(&empty);
    variables.iter().fold(format.to_string(), |told, (name, value)| {
        told.replace(&format!("{{{name}}}"), value.as_str().unwrap_or(""))
    })
}

fn with_condition(mut breakpoint: Value, condition: &Option<String>) -> Value {
    if let Some(condition) = condition {
        breakpoint["condition"] = condition.as_str().into();
    }
    breakpoint
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn integer(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0)
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
