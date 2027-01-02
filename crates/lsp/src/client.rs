//! One long-lived language server process, spoken to over JSON-RPC.
//!
//! Clients are cached process-wide by `(server, workspace root)`: starting
//! rust-analyzer costs seconds and indexes the whole workspace, so a second
//! question about the same project must reuse the first process. A client that
//! reaches ten idle minutes shuts itself down, and one whose process died is
//! replaced on the next request.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, mpsc, oneshot};

use crate::disk::Snapshot;
use crate::server::ServerSpec;
use crate::{ClientStatus, CodeAction, Diagnostic, DiagnosticsReport, Location, Symbol, WorkspaceEdit};

mod convert;
mod documents;

use convert::*;
use documents::{OpenedFile, snapshot};

/// A server with no request for this long is shut down.
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// How often the idle monitor looks at a client.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// `initialize` waits for indexing setup, which can be slower than a query.
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);
/// Time a shutting-down server gets to exit on its own.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// Lines of the server's stderr kept to explain a failure.
const STDERR_TAIL_LINES: usize = 8;
/// Characters of one stderr line kept; a stack trace line can be very long.
const STDERR_LINE_CHARS: usize = 300;
/// Time a dead server's stderr gets to drain before pending requests fail.
const STDERR_SETTLE: Duration = Duration::from_millis(500);

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value, ServerError>>>>;

/// The error a server answered a request with.
struct ServerError {
    code: i64,
    message: String,
}

impl ServerError {
    /// The server gave up only because something changed while it worked:
    /// `ContentModified` and `ServerCancelled` ask for the same request again.
    fn asks_again(&self) -> bool {
        matches!(self.code, -32801 | -32802)
    }
}

/// How long a request rests before it is asked again.
const ASK_AGAIN: Duration = Duration::from_millis(100);

/// What the reader task learns from the server's own messages.
#[derive(Default)]
struct ServerNews {
    /// By [`document_key`].
    diagnostics: Mutex<HashMap<String, DiagnosticsState>>,
    /// Work the server says it is doing, by progress token.
    working: StdMutex<HashSet<String>>,
    /// Woken when either changes.
    changed: Notify,
}

impl ServerNews {
    fn progress(&self, params: &Value) {
        let token = match params.get("token") {
            Some(Value::String(token)) => token.clone(),
            Some(token) => token.to_string(),
            None => return,
        };
        // rust-analyzer warms its caches with this; answers lack nothing meanwhile.
        if token.ends_with("cachePriming") {
            return;
        }
        let mut working = self.working.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match params.pointer("/value/kind").and_then(Value::as_str) {
            Some("begin") => {
                working.insert(token);
            }
            Some("end") => {
                working.remove(&token);
            }
            _ => return,
        }
        drop(working);
        self.changed.notify_waiters();
    }

    /// Whether the server has reported on a file and does nothing else.
    async fn settled(&self) -> bool {
        !self.diagnostics.lock().await.is_empty()
            && self
                .working
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
    }
}

struct DiagnosticsState {
    /// Bumped on every publish, so a waiter can tell a fresh report from a
    /// stale one that arrived before its own `didOpen`.
    generation: u64,
    items: Vec<Diagnostic>,
}

/// A running language server and the state needed to talk to it.
pub struct Client {
    spec: &'static ServerSpec,
    root: PathBuf,
    pid: u32,
    /// Keeps the language server subtree tied to this process on Windows.
    _bound: Option<Box<dyn Send + Sync>>,
    /// Held (shared with the reader task, which reaps it on EOF) only to kill
    /// the process; the reader and writer tasks own the pipes.
    child: Arc<StdMutex<Option<Child>>>,
    writer: mpsc::UnboundedSender<Vec<u8>>,
    pending: Arc<PendingMap>,
    news: Arc<ServerNews>,
    /// Whether the server answers `textDocument/diagnostic`.
    answers_diagnostics: AtomicBool,
    /// Files already opened, with their last sent version and content hash.
    opened: Mutex<HashMap<PathBuf, OpenedFile>>,
    /// The files on disk as the server knows them, and when they were looked at.
    seen_on_disk: Mutex<(Instant, Snapshot)>,
    next_id: AtomicU64,
    alive: Arc<AtomicBool>,
    /// The longest a report has taken after its file was sent.
    slowest_report_millis: AtomicU64,
    /// Set once a wait for the first report ended without one.
    waited_for_project: AtomicBool,
    /// The last lines the server wrote to stderr. A server that cannot start
    /// usually says why only there (a missing project toolchain, a rustup
    /// proxy with no component), so failures quote it.
    stderr_tail: Arc<StdMutex<VecDeque<String>>>,
    last_used_millis: AtomicU64,
}

impl Client {
    /// Return the live client for `(spec, root)`, starting one if needed.
    pub async fn get(spec: &'static ServerSpec, root: PathBuf) -> Result<Arc<Client>> {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let key = (spec.name, root.clone());
        if let Some(client) = cache().lock().await.get(&key).filter(|client| client.is_alive()) {
            client.touch();
            return Ok(Arc::clone(client));
        }

        // Calls that arrive while a server starts wait for that one. Starting
        // takes seconds, and every extra process would index the whole
        // workspace once more.
        let asked = Instant::now();
        let start = Arc::clone(STARTS.lock().await.entry(key.clone()).or_default());
        let mut last_failure = start.lock().await;
        if let Some(client) = cache().lock().await.get(&key).filter(|client| client.is_alive()) {
            client.touch();
            return Ok(Arc::clone(client));
        }
        // The start this call waited for failed; the next one would as well.
        if let Some((at, reason)) = last_failure.as_ref()
            && *at >= asked
        {
            bail!("{reason}");
        }
        let client = match Self::spawn(spec, root.clone()).await {
            Ok(client) => Arc::new(client),
            Err(error) => {
                *last_failure = Some((Instant::now(), format!("{error:#}")));
                return Err(error);
            }
        };
        *last_failure = None;
        cache().lock().await.insert(key, Arc::clone(&client));
        drop(last_failure);
        STARTED.store(true, Ordering::Relaxed);
        spawn_idle_monitor(&client);
        Ok(client)
    }

    /// The live client that serves `path`, if one was started. Starts none.
    pub async fn running(path: &Path) -> Option<Arc<Client>> {
        let path = canonical(path);
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        cache()
            .lock()
            .await
            .values()
            .filter(|client| {
                client.is_alive()
                    && client.spec.extensions.contains(&extension.as_str())
                    && path.starts_with(&client.root)
            })
            .max_by_key(|client| client.root.components().count())
            .cloned()
    }

    /// The server's short name.
    pub fn server_name(&self) -> &'static str {
        self.spec.name
    }

    /// The workspace root the server was started in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The server process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the process is still answering.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Whole seconds since the last request that touched this client.
    pub fn idle_secs(&self) -> u64 {
        let now = now_millis();
        now.saturating_sub(self.last_used_millis.load(Ordering::Relaxed)) / 1000
    }

    /// Diagnostics for one file, waiting until the server's report for the
    /// content currently on disk settles or `timeout` elapses.
    ///
    /// Language servers routinely publish an empty clear before their analysis
    /// finishes; waiting a brief quiet window after the first report prevents
    /// returning that transient empty notification.
    ///
    /// A server that never reported on the file is an error, not a clean file.
    /// Some servers send nothing when an edit changes no diagnostics, so an
    /// older report is still returned, marked as such.
    pub async fn diagnostics(&self, path: &Path, timeout: Duration) -> Result<DiagnosticsReport> {
        const SETTLE_QUIET: Duration = Duration::from_millis(250);
        if let Some(items) = self.settled_diagnostics(path, timeout, SETTLE_QUIET).await? {
            return Ok(DiagnosticsReport { items, current: true });
        }
        let document = document_key(&path_to_uri(&canonical(path)));
        match self.news.diagnostics.lock().await.get(&document) {
            Some(state) => Ok(DiagnosticsReport {
                items: state.items.clone(),
                current: false,
            }),
            None if !self.is_alive() => Err(self.gone()),
            None => Err(anyhow!(
                "{} has not reported on {} within {}s, so its errors are not known; it may still be reading the project, so ask again later",
                self.spec.name,
                path.display(),
                timeout.as_secs(),
            )),
        }
    }

    fn gone(&self) -> anyhow::Error {
        anyhow!(
            "language server '{}' is not running{}",
            self.spec.name,
            self.stderr_note()
        )
    }

    /// Diagnostics for the content of one file now on disk, or `None` when the
    /// server reports nothing about it before `timeout`.
    ///
    /// A server may report twice, what it finds at once before what takes
    /// longer, so the answer is the last report that no other follows within
    /// `quiet`.
    pub async fn settled_diagnostics(
        &self,
        path: &Path,
        timeout: Duration,
        quiet: Duration,
    ) -> Result<Option<Vec<Diagnostic>>> {
        let path = canonical(path);
        let document = document_key(&path_to_uri(&path));
        self.touch();

        let deadline = Instant::now() + timeout;
        if self.answers_diagnostics.load(Ordering::Relaxed) && self.project_read(&path, timeout).await? {
            let left = deadline.saturating_duration_since(Instant::now());
            return self.asked_diagnostics(&path, left).await.map(Some);
        }
        let mut generation = self.ensure_open(&path).await?;
        let sent = Instant::now();
        let first = if generation > 0 {
            deadline.min(sent.checked_add(self.patience()).unwrap_or(deadline))
        } else {
            deadline
        };
        let mut latest = None;
        loop {
            let until = match latest {
                None => first,
                Some(_) => deadline.min(Instant::now() + quiet),
            };
            let Some((newer, items)) = self.report_after(&document, generation, until).await else {
                return Ok(latest);
            };
            if latest.is_none() {
                self.note_report_after(sent.elapsed());
            }
            generation = newer;
            latest = Some(items);
        }
    }

    /// How long a file that was reported on before gets for its next report.
    ///
    /// typescript-language-server sends none when a change leaves the
    /// diagnostics as they were, so silence is judged by how long this server
    /// took so far, the reading of the project included.
    fn patience(&self) -> Duration {
        let slowest = Duration::from_millis(self.slowest_report_millis.load(Ordering::Relaxed));
        slowest.saturating_mul(4).max(Duration::from_secs(2))
    }

    fn note_report_after(&self, took: Duration) {
        let millis = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        self.slowest_report_millis.fetch_max(millis, Ordering::Relaxed);
    }

    /// The answer to a question for one file's diagnostics. rust-analyzer sends
    /// no report when a change leaves them as they were, so there is nothing to
    /// wait for, but it does answer.
    async fn asked_diagnostics(&self, path: &Path, timeout: Duration) -> Result<Vec<Diagnostic>> {
        let params = json!({ "textDocument": { "uri": path_to_uri(path) } });
        let mut answer = self.request("textDocument/diagnostic", params, timeout).await?;
        let items = answer
            .get_mut("items")
            .map(Value::take)
            .unwrap_or(Value::Array(Vec::new()));
        let items = serde_json::from_value(items).context("unexpected textDocument/diagnostic response")?;
        Ok(diagnostics_from_lsp(items, path))
    }

    /// The first report about `document` newer than `generation`, with its own
    /// generation, or `None` at `deadline`.
    async fn report_after(&self, document: &str, generation: u64, deadline: Instant) -> Option<(u64, Vec<Diagnostic>)> {
        loop {
            // Taken before the look, so a report in between is not missed.
            let published = self.news.changed.notified();
            if let Some(state) = self.news.diagnostics.lock().await.get(document)
                && state.generation > generation
            {
                return Some((state.generation, state.items.clone()));
            }
            if !self.is_alive() {
                return None;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            let _ = tokio::time::timeout(left, published).await;
        }
    }

    async fn prepare_file(&self, path: &Path) -> Result<PathBuf> {
        let path = canonical(path);
        self.touch();
        self.ensure_open(&path).await?;
        Ok(path)
    }

    /// Wait until the server knows the project, at most `timeout` and only the
    /// first time; false when it has not said so by then.
    ///
    /// A server answers as soon as it runs, from the files it has read so far:
    /// right after the start, references and renames miss every other file. Its
    /// first report on an open file comes once the project is read, whichever
    /// server it is, while each names its progress in its own way.
    pub async fn project_read(&self, path: &Path, timeout: Duration) -> Result<bool> {
        self.prepare_file(path).await?;
        let sent = Instant::now();
        let deadline = sent + timeout;
        loop {
            // Taken before the look, so a report in between is not missed.
            let published = self.news.changed.notified();
            if self.news.settled().await {
                self.note_report_after(sent.elapsed());
                return Ok(true);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if !self.is_alive() || left.is_zero() || self.waited_for_project.load(Ordering::Relaxed) {
                self.waited_for_project.store(true, Ordering::Relaxed);
                return Ok(false);
            }
            // The look above tells a report from the end of the wait.
            tokio::select! {
                () = published => {}
                () = tokio::time::sleep(left) => {}
            }
        }
    }

    /// Places the definition of the symbol at `line`/`column` (both 1-based).
    pub async fn definition(&self, path: &Path, line: u32, column: u32, timeout: Duration) -> Result<Vec<Location>> {
        let path = self.prepare_file(path).await?;
        let value = self
            .request("textDocument/definition", position_params(&path, line, column), timeout)
            .await?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let response: lsp_types::GotoDefinitionResponse =
            serde_json::from_value(value).context("unexpected textDocument/definition response")?;
        Ok(match response {
            lsp_types::GotoDefinitionResponse::Scalar(location) => vec![location_from_lsp(location)],
            lsp_types::GotoDefinitionResponse::Array(locations) => {
                locations.into_iter().map(location_from_lsp).collect()
            }
            lsp_types::GotoDefinitionResponse::Link(links) => links
                .into_iter()
                .filter_map(|link| {
                    Some(Location {
                        path: uri_to_path(link.target_uri.as_str())?,
                        line: link.target_selection_range.start.line.saturating_add(1),
                        column: link.target_selection_range.start.character.saturating_add(1),
                    })
                })
                .collect(),
        })
    }

    /// Every reference to the symbol at `line`/`column` (both 1-based).
    pub async fn references(&self, path: &Path, line: u32, column: u32, timeout: Duration) -> Result<Vec<Location>> {
        let path = self.prepare_file(path).await?;
        let mut params = position_params(&path, line, column);
        params["context"] = json!({ "includeDeclaration": true });
        let value = self.request("textDocument/references", params, timeout).await?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let locations: Vec<lsp_types::Location> =
            serde_json::from_value(value).context("unexpected textDocument/references response")?;
        Ok(locations.into_iter().map(location_from_lsp).collect())
    }

    /// The hover text for the symbol at `line`/`column` (both 1-based).
    pub async fn hover(&self, path: &Path, line: u32, column: u32, timeout: Duration) -> Result<Option<String>> {
        let path = self.prepare_file(path).await?;
        let value = self
            .request("textDocument/hover", position_params(&path, line, column), timeout)
            .await?;
        if value.is_null() {
            return Ok(None);
        }
        let hover: lsp_types::Hover =
            serde_json::from_value(value).context("unexpected textDocument/hover response")?;
        let text = hover_text(hover.contents);
        Ok(if text.trim().is_empty() { None } else { Some(text) })
    }

    /// The outline of one file.
    pub async fn document_symbols(&self, path: &Path, timeout: Duration) -> Result<Vec<Symbol>> {
        let path = self.prepare_file(path).await?;
        let params = json!({ "textDocument": { "uri": path_to_uri(&path) } });
        let value = self.request("textDocument/documentSymbol", params, timeout).await?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let response: lsp_types::DocumentSymbolResponse =
            serde_json::from_value(value).context("unexpected textDocument/documentSymbol response")?;
        Ok(match response {
            lsp_types::DocumentSymbolResponse::Flat(items) => items.into_iter().map(symbol_information).collect(),
            lsp_types::DocumentSymbolResponse::Nested(symbols) => symbols
                .into_iter()
                .map(|symbol| document_symbol(symbol, &path))
                .collect(),
        })
    }

    /// Workspace-wide symbols matching `query`.
    pub async fn workspace_symbols(&self, query: &str, timeout: Duration) -> Result<Vec<Symbol>> {
        self.touch();
        let value = self
            .request("workspace/symbol", json!({ "query": query }), timeout)
            .await?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let response: lsp_types::WorkspaceSymbolResponse =
            serde_json::from_value(value).context("unexpected workspace/symbol response")?;
        Ok(match response {
            lsp_types::WorkspaceSymbolResponse::Flat(items) => items.into_iter().map(symbol_information).collect(),
            lsp_types::WorkspaceSymbolResponse::Nested(items) => items
                .into_iter()
                .map(|item| {
                    let (path, line, column) = match item.location {
                        lsp_types::OneOf::Left(location) => (
                            uri_to_path(location.uri.as_str()),
                            location.range.start.line.saturating_add(1),
                            location.range.start.character.saturating_add(1),
                        ),
                        lsp_types::OneOf::Right(location) => (uri_to_path(location.uri.as_str()), 1, 1),
                    };
                    Symbol {
                        name: item.name,
                        kind: symbol_kind_name(item.kind),
                        path,
                        line,
                        column,
                        children: Vec::new(),
                    }
                })
                .collect(),
        })
    }

    /// The workspace edit that renames the symbol at `line`/`column` (both
    /// 1-based) to `new_name`.
    ///
    /// `None` means the server declined to rename, which is how it reports a
    /// position that names no renameable symbol.
    pub async fn rename(
        &self,
        path: &Path,
        line: u32,
        column: u32,
        new_name: &str,
        timeout: Duration,
    ) -> Result<Option<WorkspaceEdit>> {
        let path = self.prepare_file(path).await?;
        let mut params = position_params(&path, line, column);
        params["newName"] = Value::String(new_name.to_string());
        let value = self.request("textDocument/rename", params, timeout).await?;
        if value.is_null() {
            return Ok(None);
        }
        Ok(Some(parse_workspace_edit(&value)?))
    }

    /// The code actions the server offers for a 0-based range.
    pub async fn code_actions(
        &self,
        path: &Path,
        start_line: u32,
        start_character: u32,
        end_line: u32,
        end_character: u32,
        timeout: Duration,
    ) -> Result<Vec<CodeAction>> {
        let path = self.prepare_file(path).await?;
        let params = json!({
            "textDocument": { "uri": path_to_uri(&path) },
            "range": {
                "start": { "line": start_line, "character": start_character },
                "end": { "line": end_line, "character": end_character },
            },
            "context": { "diagnostics": [] },
        });
        let value = self.request("textDocument/codeAction", params, timeout).await?;
        let Some(actions) = value.as_array() else {
            return Ok(Vec::new());
        };
        let mut parsed = Vec::with_capacity(actions.len());
        for action in actions {
            let Some(title) = action.get("title").and_then(Value::as_str) else {
                continue;
            };
            let edit = action
                .get("edit")
                .filter(|e| e.is_object())
                .map(parse_workspace_edit)
                .transpose()?;
            let disabled = action
                .pointer("/disabled/reason")
                .and_then(Value::as_str)
                .map(str::to_string);
            parsed.push(CodeAction {
                title: title.to_string(),
                kind: action.get("kind").and_then(Value::as_str).map(str::to_string),
                command_only: edit.is_none() && action.get("command").is_some_and(Value::is_object),
                edit,
                disabled,
            });
        }
        Ok(parsed)
    }

    /// Ask the server to exit, then make sure the process and its children are
    /// gone and reaped. Safe to call twice.
    pub async fn shutdown(&self) {
        if self.is_alive() {
            drop(self.request("shutdown", Value::Null, SHUTDOWN_GRACE).await);
            drop(self.notify("exit", Value::Null));
        }
        self.stop_process_async().await;
    }

    async fn stop_process_async(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let child = take_child(&self.child);
        if self.pid != 0 {
            horon_agent_platform::process::kill_process_group(self.pid);
        }
        if let Some(mut child) = child {
            drop(child.start_kill());
            drop(tokio::time::timeout(Duration::from_secs(1), child.wait()).await);
        }
    }

    fn stop_process(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(mut child) = take_child(&self.child) {
            let _ = child.start_kill();
            // Without a wait the exited server becomes a zombie; the reader
            // task reaps it when it sees EOF, and this task covers shutdown
            // that happens before the EOF arrives.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = child.wait().await;
                });
            }
        }
        // Pid zero would name this process's own group, so it is refused
        // rather than signalled.
        if self.pid != 0 {
            horon_agent_platform::process::kill_process_group(self.pid);
        }
    }

    fn touch(&self) {
        self.last_used_millis.store(now_millis(), Ordering::Relaxed);
    }

    fn send(&self, message: &Value) -> Result<()> {
        self.writer
            .send(crate::framing::encode_json(message))
            .map_err(|_| anyhow!("language server '{}' is not running", self.spec.name))
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.request_once(method, &params, deadline, timeout).await? {
                Ok(value) => return Ok(value),
                Err(error) if error.asks_again() && Instant::now() + ASK_AGAIN < deadline => {
                    tokio::time::sleep(ASK_AGAIN).await;
                }
                Err(error) => bail!("{method} failed: {}", error.message),
            }
        }
    }

    async fn request_once(
        &self,
        method: &str,
        params: &Value,
        deadline: Instant,
        timeout: Duration,
    ) -> Result<Result<Value, ServerError>> {
        if !self.is_alive() {
            return Err(self.gone());
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(id, sender);

        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(error) = self.send(&message) {
            self.pending.lock().await.remove(&id);
            return Err(error);
        }

        match tokio::time::timeout_at(deadline.into(), receiver).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => Err(anyhow!(
                "language server '{}' stopped responding{}",
                self.spec.name,
                self.stderr_note()
            )),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(anyhow!(
                    "{method} timed out after {}s{}",
                    timeout.as_secs(),
                    self.stderr_note()
                ))
            }
        }
    }

    /// The server's recent stderr, as lines to append to an error, or nothing.
    fn stderr_note(&self) -> String {
        let tail = self.stderr_tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if tail.is_empty() {
            return String::new();
        }
        let mut note = format!("\n{} stderr (last {} lines):", self.spec.name, tail.len());
        for line in tail.iter() {
            note.push_str("\n  ");
            note.push_str(line);
        }
        note
    }

    async fn initialize(&self) -> Result<()> {
        let root_uri = path_to_uri(&self.root);
        let folder_name = self
            .root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string());

        let capabilities = json!({
            "general": { "positionEncodings": ["utf-16"] },
            "workspace": { "applyEdit": false, "configuration": true, "workspaceFolders": true, "symbol": {} },
            "textDocument": {
                "synchronization": { "dynamicRegistration": false, "didSave": false, "willSave": false, "willSaveWaitUntil": false },
                "publishDiagnostics": { "relatedInformation": false, "versionSupport": false, "codeDescriptionSupport": false, "dataSupport": false },
                "definition": { "linkSupport": true },
                "references": {},
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
            },
            "window": { "workDoneProgress": true },
        });

        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "horon-agent", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": folder_name }],
            "capabilities": capabilities,
        });
        // rust-analyzer otherwise starts `cargo check` on save, which spends
        // minutes of CPU on a workspace nobody asked to build.
        if self.spec.name == "rust-analyzer" {
            params["initializationOptions"] = json!({ "checkOnSave": false });
        }

        // The cause goes into the message itself: the tool prints the error's
        // outermost line, and a bare context would hide the server's stderr.
        let answer = self
            .request("initialize", params, INITIALIZE_TIMEOUT)
            .await
            .map_err(|error| anyhow!("initialize request failed: {error:#}"))?;
        let answers = answer
            .pointer("/capabilities/diagnosticProvider")
            .is_some_and(|provider| !provider.is_null());
        self.answers_diagnostics.store(answers, Ordering::Relaxed);
        self.notify("initialized", json!({}))?;
        Ok(())
    }

    async fn spawn(spec: &'static ServerSpec, root: PathBuf) -> Result<Self> {
        // Before the server reads the files, so nothing falls in between.
        let started = Instant::now();
        let seen = if spec.watches_disk {
            Snapshot::default()
        } else {
            snapshot(&root, spec).await?
        };
        let mut command = Command::new(spec.program);
        command
            .args(spec.args)
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        horon_agent_platform::process::isolate_process_group(command.as_std_mut());

        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {} ({})", spec.name, spec.program))?;
        let pid = child.id().unwrap_or_default();
        let bound = horon_agent_platform::process::try_end_with_this_process(pid);
        let missing_pipe = |pipe| anyhow!("{}: {pipe} is unavailable", spec.name);
        let stdin = child.stdin.take().ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| missing_pipe("stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| missing_pipe("stderr"))?;

        let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));
        let news = Arc::new(ServerNews::default());
        let alive = Arc::new(AtomicBool::new(true));
        let child_slot = Arc::new(StdMutex::new(Some(child)));

        {
            let (name, alive) = (spec.name, Arc::clone(&alive));
            tokio::spawn(async move {
                let mut stdin = stdin;
                while let Some(frame) = writer_rx.recv().await {
                    if stdin.write_all(&frame).await.is_err() || stdin.flush().await.is_err() {
                        horon_agent_logging::warn(&format!("lsp [{name}]: stdin closed; marking the server dead"));
                        alive.store(false, Ordering::SeqCst);
                        break;
                    }
                }
            });
        }

        let stderr_tail = Arc::new(StdMutex::new(VecDeque::with_capacity(STDERR_TAIL_LINES)));
        let stderr_pump = {
            let (name, tail) = (spec.name, Arc::clone(&stderr_tail));
            tokio::spawn(async move {
                // By bytes: text in another encoding must not end the reading,
                // or the server stops once the pipe is full.
                let mut lines = BufReader::new(stderr).split(b'\n');
                while let Ok(Some(line)) = lines.next_segment().await {
                    let line = String::from_utf8_lossy(&line);
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    horon_agent_logging::debug(&format!("lsp [{name}] stderr: {trimmed}"));
                    let mut tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if tail.len() == STDERR_TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(trimmed.chars().take(STDERR_LINE_CHARS).collect());
                }
            })
        };

        {
            let (pending, news) = (Arc::clone(&pending), Arc::clone(&news));
            let (alive, writer, child_slot) = (Arc::clone(&alive), writer_tx.clone(), Arc::clone(&child_slot));
            let (name, root) = (spec.name, root.clone());
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                loop {
                    match crate::framing::read_message(&mut reader).await {
                        Ok(Some(body)) => match serde_json::from_slice::<Value>(&body) {
                            Ok(msg) => handle_message(msg, &pending, &news, &writer, name, &root).await,
                            Err(err) => horon_agent_logging::warn(&format!("lsp [{name}]: unparsable message: {err}")),
                        },
                        Ok(None) => {
                            horon_agent_logging::debug(&format!("lsp [{name}]: stdout closed"));
                            break;
                        }
                        Err(err) => {
                            horon_agent_logging::warn(&format!("lsp [{name}]: read error: {err}"));
                            break;
                        }
                    }
                }
                alive.store(false, Ordering::SeqCst);
                // A server that exits writes its reason to stderr just before
                // closing stdout; the waiting requests fail once that reason is
                // read, so their errors can quote it.
                if tokio::time::timeout(STDERR_SETTLE, stderr_pump).await.is_err() {
                    horon_agent_logging::debug(&format!("lsp [{name}]: stderr still open after stdout closed"));
                }
                pending.lock().await.clear();
                news.changed.notify_waiters();
                if let Some(mut child) = take_child(&child_slot) {
                    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
                }
            });
        }

        let client = Self {
            spec,
            root,
            pid,
            _bound: bound,
            child: child_slot,
            writer: writer_tx,
            pending,
            news,
            answers_diagnostics: AtomicBool::new(false),
            opened: Mutex::new(HashMap::new()),
            seen_on_disk: Mutex::new((started, seen)),
            next_id: AtomicU64::new(1),
            alive,
            slowest_report_millis: AtomicU64::new(0),
            waited_for_project: AtomicBool::new(false),
            stderr_tail,
            last_used_millis: AtomicU64::new(now_millis()),
        };
        client.initialize().await?;
        Ok(client)
    }

    /// Shut down and reap every cached language server concurrently.
    ///
    /// Called before `std::process::exit` or `exec` reload, which bypass `Drop`.
    pub async fn shutdown_all() {
        if !has_started() {
            return;
        }
        let clients: Vec<Arc<Client>> = {
            let mut cache = cache().lock().await;
            cache.drain().map(|(_, client)| client).collect()
        };
        if clients.is_empty() {
            return;
        }
        let mut tasks = tokio::task::JoinSet::new();
        for client in clients {
            tasks.spawn(async move {
                client.shutdown().await;
            });
        }
        while tasks.join_next().await.is_some() {}
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop_process();
    }
}

static STARTED: AtomicBool = AtomicBool::new(false);

/// Whether this process ever started a language server.
pub fn has_started() -> bool {
    STARTED.load(Ordering::Relaxed)
}

/// Every live language server process.
pub async fn running_clients() -> Vec<ClientStatus> {
    let mut cache = cache().lock().await;
    cache.retain(|_, client| client.is_alive());
    let mut statuses: Vec<ClientStatus> = cache
        .values()
        .map(|client| ClientStatus {
            server: client.spec.name,
            root: client.root.clone(),
            pid: client.pid,
            idle_secs: client.idle_secs(),
        })
        .collect();
    statuses.sort_by(|a, b| (a.server, &a.root).cmp(&(b.server, &b.root)));
    statuses
}

type CacheKey = (&'static str, PathBuf);

static CACHE: LazyLock<Mutex<HashMap<CacheKey, Arc<Client>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Held while a server starts, with when and why the last start failed.
type Start = Arc<Mutex<Option<(Instant, String)>>>;

static STARTS: LazyLock<Mutex<HashMap<CacheKey, Start>>> = LazyLock::new(Mutex::default);

fn cache() -> &'static Mutex<HashMap<CacheKey, Arc<Client>>> {
    &CACHE
}

fn spawn_idle_monitor(client: &Arc<Client>) {
    let weak: Weak<Client> = Arc::downgrade(client);
    let key: CacheKey = (client.spec.name, client.root.clone());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(IDLE_CHECK_INTERVAL).await;
            let Some(client) = weak.upgrade() else {
                return;
            };
            if !client.is_alive() {
                return;
            }
            if client.idle_secs() < IDLE_TIMEOUT.as_secs() {
                continue;
            }
            horon_agent_logging::debug(&format!(
                "lsp [{}]: shutting down after {}s idle",
                client.spec.name,
                client.idle_secs()
            ));
            client.shutdown().await;
            cache().lock().await.remove(&key);
            return;
        }
    });
}

/// Handle one message from the server: a response, a notification, or a
/// server-to-client request that must be answered so the server keeps going.
async fn handle_message(
    message: Value,
    pending: &PendingMap,
    news: &ServerNews,
    writer: &mpsc::UnboundedSender<Vec<u8>>,
    server_name: &str,
    root: &Path,
) {
    let Value::Object(mut obj) = message else {
        return;
    };
    if obj.get("method").and_then(Value::as_str).is_some() {
        if let Some(id) = obj.remove("id") {
            let Some(Value::String(method)) = obj.remove("method") else {
                return;
            };
            let params = obj.remove("params");
            let result = server_request_result(&method, params.as_ref(), server_name, root);
            let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
            let _ = writer.send(crate::framing::encode_json(&response));
            return;
        }

        if obj.get("method").and_then(Value::as_str) == Some("$/progress") {
            if let Some(params) = obj.get("params") {
                news.progress(params);
            }
            return;
        }
        if obj.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics") {
            let Some(params) = obj.remove("params") else {
                return;
            };
            match serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(params) {
                Ok(params) => {
                    let uri = params.uri.as_str().to_string();
                    let path = uri_to_path(&uri).unwrap_or_default();
                    let items = diagnostics_from_lsp(params.diagnostics, &path);
                    let mut map = news.diagnostics.lock().await;
                    let document = document_key(&uri);
                    let generation = map.get(&document).map_or(0, |state| state.generation) + 1;
                    map.insert(document, DiagnosticsState { generation, items });
                    drop(map);
                    news.changed.notify_waiters();
                }
                Err(error) => {
                    horon_agent_logging::warn(&format!("lsp [{server_name}]: unparsable publishDiagnostics: {error}"));
                }
            }
        }
        return;
    }

    let Some(id) = obj.get("id").and_then(Value::as_u64) else {
        return;
    };
    let Some(sender) = pending.lock().await.remove(&id) else {
        return;
    };
    let outcome = match obj.remove("error").filter(|error| !error.is_null()) {
        Some(error) => Err(ServerError {
            code: error.get("code").and_then(Value::as_i64).unwrap_or_default(),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| error.to_string(), str::to_owned),
        }),
        None => Ok(obj.remove("result").unwrap_or(Value::Null)),
    };
    let _ = sender.send(outcome);
}

/// The result for a request the server sent us.
fn server_request_result(method: &str, params: Option<&Value>, server_name: &str, root: &Path) -> Value {
    match method {
        // A language server asks for its settings through us. The defaults are
        // what we want, so a `rust-analyzer` section only pins the check mode
        // we already requested at initialize time.
        "workspace/configuration" => {
            let Some(items) = params.and_then(|p| p.get("items")).and_then(Value::as_array) else {
                return Value::Array(Vec::new());
            };
            Value::Array(
                items
                    .iter()
                    .map(|item| {
                        let section = item.get("section").and_then(Value::as_str).unwrap_or("");
                        if server_name == "rust-analyzer" && section.starts_with("rust-analyzer") {
                            json!({ "checkOnSave": false })
                        } else {
                            json!({})
                        }
                    })
                    .collect(),
            )
        }
        "workspace/workspaceFolders" => {
            let name = root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            json!([{ "uri": path_to_uri(root), "name": name }])
        }
        "workspace/applyEdit" => json!({ "applied": false }),
        "window/showMessageRequest" => Value::Null,
        _ => Value::Null,
    }
}

/// The path without links, also for a file that isn't there: its folder is one
/// the server may serve under the folder's real name.
fn canonical(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    match (path.parent().map(std::fs::canonicalize), path.file_name()) {
        (Some(Ok(folder)), Some(name)) => folder.join(name),
        _ => path.to_path_buf(),
    }
}

/// Remove and return the child process, if it has not already been taken.
fn take_child(slot: &StdMutex<Option<Child>>) -> Option<Child> {
    let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    slot.take()
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}
