//! MCP Client - handles communication with a single MCP server

use super::protocol::*;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

/// Shared communication handle for an MCP server.
/// Multiple sessions can hold clones of this and send concurrent requests.
/// Request/response correlation by ID ensures no interference.
#[derive(Clone)]
pub struct McpHandle {
    pub(crate) name: String,
    request_id: Arc<AtomicU64>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>>,
    /// Set by the reader on stdout EOF: no reply can arrive, so requests fail fast.
    closed: Arc<AtomicBool>,
    writer_tx: mpsc::Sender<String>,
    server_info: Arc<std::sync::RwLock<Option<ServerInfo>>>,
    capabilities: Arc<std::sync::RwLock<ServerCapabilities>>,
    tools: Arc<std::sync::RwLock<Vec<McpToolDef>>>,
    /// Cached `resources/list` result. `None` means "not fetched or invalidated
    /// since", which is distinct from a server that legitimately has none.
    resources: Arc<std::sync::RwLock<Option<Vec<McpResourceDef>>>>,
    /// Cached `prompts/list` result, with the same `None` = stale rule.
    prompts: Arc<std::sync::RwLock<Option<Vec<McpPromptDef>>>>,
    /// Reply timeout applied to every request on this server.
    request_timeout: std::time::Duration,
    /// Server-initiated notifications, by method. A frame with a `method` and
    /// no `id` lands here instead of being dropped, so a server that changes
    /// its tool list can say so.
    ///
    /// Never read: the sender exists so the channel stays open exactly as long
    /// as the connection does, which is what lets the watcher detect a dropped
    /// connection as a closed channel.
    #[expect(
        dead_code,
        reason = "kept alive so the notification channel outlives the reader task"
    )]
    notifications: mpsc::UnboundedSender<String>,
    /// The single receiving half of [`Self::notifications`]. One consumer per
    /// connection: taking it twice yields `None`, which keeps the watcher count
    /// at one even when several sessions share the handle.
    notifications_rx: NotificationReceiver,
}

/// Method forwarded to the notification sink when the transport can no longer
/// deliver replies. Never sent by a real server: it is how the connection
/// watcher learns it must run the reconnect ladder.
pub const TRANSPORT_CLOSED_NOTIFICATION: &str = "horon-agent/transport_closed";

/// Notification a server sends when its resource list changed.
pub const RESOURCES_LIST_CHANGED_NOTIFICATION: &str = "notifications/resources/list_changed";

/// Notification a server sends when its prompt list changed.
pub const PROMPTS_LIST_CHANGED_NOTIFICATION: &str = "notifications/prompts/list_changed";

/// The single receiving half of a connection's notification channel. Wrapped so
/// the watcher can take it exactly once, however many handles exist.
pub(crate) type NotificationReceiver = Arc<std::sync::Mutex<Option<mpsc::UnboundedReceiver<String>>>>;

fn notification_channel() -> (mpsc::UnboundedSender<String>, NotificationReceiver) {
    let (tx, rx) = mpsc::unbounded_channel();
    (tx, Arc::new(std::sync::Mutex::new(Some(rx))))
}

/// Notification that tells a server to stop working on a request nobody waits
/// for any more.
pub(super) const CANCELLED_NOTIFICATION: &str = "notifications/cancelled";

/// Pages one list may have. The bound only stops a server that never stops
/// handing out new cursors.
const MAX_LIST_PAGES: usize = 1_000;

/// Longest `data` of a JSON-RPC error repeated in the message.
const MAX_ERROR_DATA_CHARS: usize = 500;
/// How much of a server's last stderr line is repeated in an error.
const MAX_LAST_WORDS: usize = 500;
/// How long to wait for the stderr of a server that already exited.
const STDERR_DRAIN: std::time::Duration = std::time::Duration::from_millis(500);

/// Clear one list cache so the next read refetches it.
pub(super) fn invalidate_list<T>(cache: &std::sync::RwLock<Option<Vec<T>>>) {
    *cache.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Removes waiters on timeout, send failure and cancellation of the caller, and
/// tells the server when it was still working on the request.
struct PendingRequest {
    id: u64,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>>,
    /// Where to send the cancellation while the server may still be working:
    /// from the moment the request was queued until its reply arrived.
    cancel: Option<mpsc::Sender<String>>,
}

impl PendingRequest {
    /// Without this a stopped or timed-out call keeps running in the server.
    /// A full queue drops the notice, which the protocol allows: it is advice.
    fn notify_cancelled(&self) {
        let Some(writer) = &self.cancel else { return };
        let notice = JsonRpcNotification::new(
            CANCELLED_NOTIFICATION,
            Some(serde_json::json!({ "requestId": self.id, "reason": "The client stopped waiting" })),
        );
        match serde_json::to_string(&notice) {
            Ok(notice) => {
                if writer.try_send(notice + "\n").is_err() {
                    crate::logging::debug("MCP: could not queue a cancellation notice");
                }
            }
            Err(error) => crate::logging::debug(&format!("MCP: could not write a cancellation notice: {error}")),
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.notify_cancelled();
        if let Ok(mut pending) = self.pending.try_lock() {
            pending.remove(&self.id);
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let pending = Arc::clone(&self.pending);
            let id = self.id;
            runtime.spawn(async move {
                pending.lock().await.remove(&id);
            });
        }
    }
}

/// Default reply timeout when a server config does not set `timeout_secs`.
pub const DEFAULT_MCP_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// A separate budget for the complete remote connection, including OAuth refresh.
const REMOTE_MCP_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Resolve the per-request reply timeout for a server config.
pub fn request_timeout_for(config: &McpServerConfig) -> std::time::Duration {
    config
        .timeout_secs
        .filter(|secs| *secs > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(DEFAULT_MCP_REQUEST_TIMEOUT)
}

/// The root list this connection serves a server asking `roots/list`.
///
/// `[mcp] expose_roots` turns this on; off is the default. The single root is
/// the working directory the connection speaks for: the session project folder
/// when one is given, the process working directory otherwise. `None` means the
/// connection declares no `roots` capability and refuses `roots/list`, so a
/// capability is never claimed without being served.
pub(super) fn resolve_roots(working_dir: Option<&std::path::Path>) -> Option<Vec<McpRoot>> {
    if !crate::config::config().mcp.expose_roots {
        return None;
    }
    let dir = match working_dir {
        Some(dir) => dir.to_path_buf(),
        None => match std::env::current_dir() {
            Ok(dir) => dir,
            Err(err) => {
                crate::logging::warn(&format!(
                    "MCP: cannot resolve the working directory for roots/list: {err}"
                ));
                return None;
            }
        },
    };
    let roots: Vec<McpRoot> = McpRoot::directory(&dir).into_iter().collect();
    (!roots.is_empty()).then_some(roots)
}

/// Write one answer to a server-initiated request without blocking the reader.
///
/// The writer channel is bounded, so waiting on room inline would stop the
/// reader from handling the frames behind this one. `try_send` covers the
/// common case and a task waits for room in the rare full case. A closed
/// channel means the transport is gone: say so once and keep reading, because
/// the reader still has to reach EOF to publish the transport-closed signal.
fn send_server_reply(
    writer: &mpsc::Sender<String>,
    server: &str,
    method: &str,
    reply: Value,
    closed_logged: &mut bool,
) {
    let Ok(frame) = serde_json::to_string(&reply) else {
        crate::logging::warn(&format!("MCP [{server}]: could not serialize the reply to '{method}'"));
        return;
    };
    let frame = frame + "\n";
    match writer.try_send(frame) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(frame)) => {
            let writer = writer.clone();
            let server = server.to_string();
            let method = method.to_string();
            tokio::spawn(async move {
                if writer.send(frame).await.is_err() {
                    crate::logging::warn(&format!(
                        "MCP [{server}]: transport closed while queueing the reply to '{method}'"
                    ));
                }
            });
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {
            if !*closed_logged {
                *closed_logged = true;
                crate::logging::warn(&format!(
                    "MCP [{server}]: transport closed, cannot answer '{method}' or any later server request"
                ));
            }
        }
    }
}

impl McpHandle {
    /// Send a request and wait for response
    pub async fn request(&self, method: &str, params: Option<Value>) -> Result<JsonRpcResponse> {
        let id = self.request_id.fetch_add(1, Ordering::SeqCst);
        let request = JsonRpcRequest::new(id, method, params);

        let msg = serde_json::to_string(&request)? + "\n";
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            if self.closed.load(Ordering::SeqCst) {
                anyhow::bail!("MCP server '{}' exited (connection closed)", self.name);
            }
            pending.insert(id, tx);
        }
        let mut waiter = PendingRequest {
            id,
            pending: Arc::clone(&self.pending),
            cancel: None,
        };
        // Include channel backpressure in the deadline, not just the reply.
        let response = tokio::time::timeout(self.request_timeout, async {
            self.writer_tx.send(msg).await.context("Failed to send request")?;
            // `initialize` is the one request a client must not cancel.
            if method != "initialize" {
                waiter.cancel = Some(self.writer_tx.clone());
            }
            // Worded apart from the refusal above: the server has the request
            // and may have run it, so this failure must not read as one that is
            // safe to send again.
            rx.await
                .map_err(|_| anyhow::anyhow!("MCP server '{}' exited before it answered", self.name))
        })
        .await
        .with_context(|| format!(
            "Request timeout after {}s (raise `timeout_secs` for MCP server '{}' if its tools legitimately run longer)",
            self.request_timeout.as_secs(), self.name
        ))?;
        waiter.cancel = None;
        let response = response?;

        if let Some(err) = &response.error {
            anyhow::bail!("{}", describe_rpc_error(err));
        }

        Ok(response)
    }

    /// Fetch every page of one list.
    async fn list_all<P: ListPage>(&self, method: &str) -> Result<Vec<P::Item>> {
        let mut items = Vec::new();
        let mut cursors = std::collections::HashSet::new();
        let mut params = None;
        loop {
            let response = self.request(method, params).await?;
            let result = response.result.with_context(|| format!("No result from {method}"))?;
            let (page, next) = serde_json::from_value::<P>(result)?.into_parts();
            items.extend(page);
            let Some(cursor) = next.filter(|cursor| !cursor.is_empty()) else {
                return Ok(items);
            };
            if cursors.len() + 1 >= MAX_LIST_PAGES || !cursors.insert(cursor.clone()) {
                crate::logging::warn(&format!(
                    "MCP [{}]: {method} keeps returning cursors; using the {} entries read so far",
                    self.name,
                    items.len()
                ));
                return Ok(items);
            }
            params = Some(serde_json::json!({ "cursor": cursor }));
        }
    }

    /// Call a tool
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<ToolCallResult> {
        let arguments = if arguments.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            arguments
        };
        let params = ToolCallParams {
            name: name.to_string(),
            arguments,
        };

        let response = self.request("tools/call", Some(serde_json::to_value(params)?)).await?;

        let result = response.result.context("No result from tool call")?;
        let tool_result: ToolCallResult = serde_json::from_value(result)?;

        Ok(tool_result)
    }

    /// Whether the transport can no longer deliver replies. Closed handles
    /// must be replaced by a fresh connection, never used to replay a call.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst) || self.writer_tx.is_closed()
    }

    /// Take the notification receiver for this connection, if this is the first
    /// caller. `None` means another watcher already owns it.
    pub fn take_notifications(&self) -> Option<mpsc::UnboundedReceiver<String>> {
        self.notifications_rx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// Get the server name
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Get server info
    pub fn server_info(&self) -> Option<ServerInfo> {
        self.server_info
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Get available tools
    pub fn tools(&self) -> Vec<McpToolDef> {
        self.tools
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Refresh the list of available tools
    pub async fn refresh_tools(&self) -> Result<()> {
        let mut tools = self.list_all::<ToolsListResult>("tools/list").await?;
        // A second entry under one name can't be called apart from the first,
        // and would only cost both of them that name.
        let mut names = std::collections::HashSet::new();
        tools.retain(|tool| names.insert(tool.name.clone()));
        super::tool::sanitize_tools(&mut tools);
        *self.tools.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = tools;
        Ok(())
    }

    /// The capabilities the server declared in its `initialize` result.
    pub fn server_capabilities(&self) -> ServerCapabilities {
        self.capabilities
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Whether the server advertised the `resources` capability.
    pub fn supports_resources(&self) -> bool {
        self.server_capabilities().resources.is_some()
    }

    /// Whether the server advertised the `prompts` capability.
    pub fn supports_prompts(&self) -> bool {
        self.server_capabilities().prompts.is_some()
    }

    /// The server's resource list, taken from the cache when an earlier call
    /// already fetched it. A `resources/list_changed` notification empties the
    /// cache, so this refetches after one.
    pub async fn list_resources(&self) -> Result<Vec<McpResourceDef>> {
        if let Some(cached) = self
            .resources
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return Ok(cached);
        }
        self.refresh_resources().await
    }

    /// Fetch the resource list and replace the cache.
    pub async fn refresh_resources(&self) -> Result<Vec<McpResourceDef>> {
        self.require_capability(self.supports_resources(), "resources")?;
        let mut resources = self.list_all::<ResourcesListResult>("resources/list").await?;
        super::tool::sanitize_resources(&mut resources);
        *self.resources.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(resources.clone());
        Ok(resources)
    }

    /// Read one resource body. A server without the `resources` capability is
    /// rejected before any request is written.
    pub async fn read_resource(&self, uri: &str) -> Result<ReadResourceResult> {
        self.require_capability(self.supports_resources(), "resources")?;
        let params = serde_json::to_value(ReadResourceParams { uri })?;
        let response = self.request("resources/read", Some(params)).await?;
        let result = response.result.context("No result from resources/read")?;
        Ok(serde_json::from_value(result)?)
    }

    /// The server's prompt list, with the same cache rule as resources.
    pub async fn list_prompts(&self) -> Result<Vec<McpPromptDef>> {
        if let Some(cached) = self
            .prompts
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return Ok(cached);
        }
        self.refresh_prompts().await
    }

    /// Fetch the prompt list and replace the cache.
    pub async fn refresh_prompts(&self) -> Result<Vec<McpPromptDef>> {
        self.require_capability(self.supports_prompts(), "prompts")?;
        let mut prompts = self.list_all::<PromptsListResult>("prompts/list").await?;
        super::tool::sanitize_prompts(&mut prompts);
        *self.prompts.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prompts.clone());
        Ok(prompts)
    }

    /// Expand one prompt on the server.
    pub async fn get_prompt(&self, name: &str, arguments: Option<Value>) -> Result<GetPromptResult> {
        self.require_capability(self.supports_prompts(), "prompts")?;
        let params = serde_json::to_value(GetPromptParams {
            name: name.to_string(),
            arguments,
        })?;
        let response = self.request("prompts/get", Some(params)).await?;
        let result = response.result.context("No result from prompts/get")?;
        Ok(serde_json::from_value(result)?)
    }

    /// Drop the cached resource list so the next call refetches it.
    pub fn invalidate_resources(&self) {
        invalidate_list(&self.resources);
    }

    /// Drop the cached prompt list so the next call refetches it.
    pub fn invalidate_prompts(&self) {
        invalidate_list(&self.prompts);
    }

    /// Reject a method the server never declared, instead of writing a request
    /// it would answer with a protocol error.
    fn require_capability(&self, supported: bool, capability: &str) -> Result<()> {
        if supported {
            return Ok(());
        }
        anyhow::bail!("{}", unsupported_capability_message(capability, &self.name))
    }
}

/// A server's error as one line. `data` is where most servers say which argument
/// was wrong, so it is part of the message.
fn describe_rpc_error(error: &JsonRpcError) -> String {
    let clean_message = crate::message::strip_ansi_escape_sequences(&error.message);
    let mut line = format!("MCP error {}: {}", error.code, clean_message);
    let raw_data = match &error.data {
        None | Some(Value::Null) => return line,
        Some(Value::String(text)) => text.clone(),
        Some(data) => data.to_string(),
    };
    let data = crate::message::strip_ansi_escape_sequences(&raw_data);
    if data.is_empty() || clean_message.contains(&data) {
        return line;
    }
    line.push_str(" (");
    line.extend(data.chars().take(MAX_ERROR_DATA_CHARS));
    if data.chars().nth(MAX_ERROR_DATA_CHARS).is_some() {
        line.push('…');
    }
    line.push(')');
    line
}

/// The message a caller gets for a capability the server never advertised, used
/// both when the client refuses to send the request and when the tool reports
/// the capability as missing.
pub fn unsupported_capability_message(capability: &str, server: &str) -> String {
    format!(
        "MCP {capability} are not supported by '{server}' (the server did not advertise the {capability} capability)"
    )
}

/// MCP Client - owns the child process and provides shared handles.
/// Only one McpClient exists per MCP server process, but many McpHandle
/// clones can be distributed to different sessions.
pub struct McpClient {
    handle: McpHandle,
    backend: Backend,
    resources: Option<crate::session_processes::ProcessTicket>,
}

/// What actually carries the JSON-RPC messages for a client.
enum Backend {
    /// Local child process speaking newline-delimited JSON over stdio.
    Stdio(StdioChild),
    /// Remote server over Streamable HTTP or legacy SSE.
    Remote(super::remote::RemoteConnection),
}

/// The stdio child one connection owns.
pub(crate) enum StdioChild {
    /// Started by this client from the configured command.
    Direct(Child),
    /// Started by the host's package supervision. The process owns its tree,
    /// its pipes' descriptors and the catalog lease that keeps its copy on
    /// disk, so this connection keeps it alive and never signals the tree
    /// itself.
    Supervised(Box<crate::packages::PackageProcess>),
}

impl StdioChild {
    /// Whether the child is still running, without blocking.
    fn is_running(&mut self) -> bool {
        match self {
            Self::Direct(child) => matches!(child.try_wait(), Ok(None)),
            Self::Supervised(process) => matches!(process.try_wait(), Ok(None)),
        }
    }

    /// Stop the child after the wire's shutdown frame was sent.
    fn stop(&mut self) {
        match self {
            Self::Direct(child) => {
                let _ = child.start_kill();
            }
            Self::Supervised(process) => {
                if let Err(error) = process.terminate() {
                    crate::logging::warn(&format!("MCP: could not stop the package child: {error:#}"));
                }
            }
        }
    }
}

impl McpClient {
    /// Connect to an MCP server, inheriting the current process working directory
    pub async fn connect(name: String, config: &McpServerConfig) -> Result<Self> {
        Self::connect_in_dir(name, config, None).await
    }

    /// Connect to an MCP server, optionally running it in `working_dir`.
    ///
    /// The working directory is only applied when it exists; otherwise the
    /// subprocess falls back to inheriting the current process cwd (issue #557).
    pub async fn connect_in_dir(
        name: String,
        config: &McpServerConfig,
        working_dir: Option<&std::path::Path>,
    ) -> Result<Self> {
        // One gate covers every non-package MCP connection: a configured
        // server, a manager reconnect, the shared pool, `mcp connect`, and a
        // package's remote entry all arrive here.
        let transport = config.remote_transport();
        let operation = if transport.is_some() {
            crate::mcp::hosted::HostedOperation::Remote
        } else {
            crate::mcp::hosted::HostedOperation::Stdio
        };
        crate::mcp::hosted::check_current(&crate::mcp::hosted::HostedRequest::server(operation, &name))?;
        if let Some(transport) = transport {
            return Self::connect_remote(name, config, transport, resolve_roots(working_dir)).await;
        }
        let working_dir = working_dir.filter(|dir| dir.is_dir());
        crate::logging::info(&format!(
            "MCP: Connecting to '{}' ({} {:?}) cwd={:?}",
            name, config.command, config.args, working_dir
        ));

        // Credentials must be opted into an MCP server explicitly through its
        // config. The long-lived horon-agent daemon contains provider credentials in
        // its process environment, and blindly inheriting them exposes those
        // credentials to every configured MCP executable (issue #771).
        let inherited: HashMap<String, String> = std::env::vars().collect();
        let env = mcp_child_env(inherited, &config.env);

        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .envs(&env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = working_dir {
            command.current_dir(dir);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("Failed to spawn MCP server: {}", config.command))?;

        let stdin = child.stdin.take().context("No stdin")?;
        let stdout = child.stdout.take().context("No stdout")?;
        let stderr = child.stderr.take().context("No stderr")?;

        Self::connect_stdio(
            name,
            config,
            stdin,
            stdout,
            stderr,
            StdioChild::Direct(child),
            resolve_roots(working_dir),
        )
        .await
    }

    /// Connect to a package's declared MCP mode over the host's package child
    /// supervision.
    ///
    /// `process` was started by
    /// [`crate::packages::PackageExecutable::start_with_arguments`]: it is
    /// already digest-checked, pinned and inside the package's own process
    /// scope, and this connection only adopts its pipes. A package child
    /// declares no MCP roots: its working directory is the installed copy, so
    /// the host's project root is not what the server was pointed at.
    pub async fn connect_package(
        name: String,
        config: &McpServerConfig,
        mut process: crate::packages::PackageProcess,
    ) -> Result<Self> {
        crate::logging::info(&format!(
            "MCP: Connecting to package server '{name}' (pid {})",
            process.pid()
        ));
        let stdin = process.take_stdin().context("the package child has no stdin")?;
        let stdout = process.take_stdout().context("the package child has no stdout")?;
        let stderr = process.take_stderr().context("the package child has no stderr")?;
        let stdin = tokio::process::ChildStdin::from_std(stdin).context("adopt the package child's stdin")?;
        let stdout = tokio::process::ChildStdout::from_std(stdout).context("adopt the package child's stdout")?;
        let stderr = tokio::process::ChildStderr::from_std(stderr).context("adopt the package child's stderr")?;
        Self::connect_stdio(
            name,
            config,
            stdin,
            stdout,
            stderr,
            StdioChild::Supervised(Box::new(process)),
            None,
        )
        .await
    }

    /// Wire one stdio transport: stderr logging, the writer, the reader, the
    /// shared handle and the handshake.
    async fn connect_stdio(
        name: String,
        config: &McpServerConfig,
        mut stdin: tokio::process::ChildStdin,
        stdout: tokio::process::ChildStdout,
        stderr: tokio::process::ChildStderr,
        child: StdioChild,
        roots: Option<Vec<McpRoot>>,
    ) -> Result<Self> {
        // Spawn stderr reader
        let server_name = name.clone();
        let last_words = Arc::new(std::sync::Mutex::new(String::new()));
        let heard = Arc::clone(&last_words);
        let mut stderr_reader = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let lossy = String::from_utf8_lossy(&buf);
                        let clean = crate::message::strip_ansi_escape_sequences(lossy.trim());
                        if !clean.is_empty() {
                            crate::logging::warn(&format!("MCP [{}] stderr: {}", server_name, clean));
                            let line = horon_agent_core::util::truncate_str(&clean, MAX_LAST_WORDS);
                            *heard.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = line.to_string();
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        // Setup channels
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>> = Arc::new(Mutex::new(HashMap::new()));
        let (writer_tx, mut writer_rx) = mpsc::channel::<String>(32);

        // Spawn writer task
        tokio::spawn(async move {
            while let Some(msg) = writer_rx.recv().await {
                if stdin.write_all(msg.as_bytes()).await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        // Spawn reader task
        let pending_clone = Arc::clone(&pending);
        let closed = Arc::new(AtomicBool::new(false));
        let closed_clone = Arc::clone(&closed);
        let reader_name = name.clone();
        let (notifications, notifications_rx) = notification_channel();
        let reader_notifications = notifications.clone();
        // Created before the reader so a list_changed notification clears the
        // same caches the handle readers consult.
        let resources: Arc<std::sync::RwLock<Option<Vec<McpResourceDef>>>> = Arc::new(std::sync::RwLock::new(None));
        let prompts: Arc<std::sync::RwLock<Option<Vec<McpPromptDef>>>> = Arc::new(std::sync::RwLock::new(None));
        let reader_resources = Arc::clone(&resources);
        let reader_prompts = Arc::clone(&prompts);
        let mut reader = BufReader::new(stdout);
        let reader_replies = writer_tx.clone();
        let reader_roots = roots.clone();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut closed_reply_logged = false;
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) => {
                        crate::logging::debug(&format!("MCP [{}]: stdout EOF", reader_name));
                        break;
                    }
                    Ok(_) => {
                        let Ok(line) = std::str::from_utf8(&buf) else {
                            crate::logging::debug(&format!(
                                "MCP [{}] non-UTF-8 stdout output ({} bytes); skipping",
                                reader_name,
                                buf.len()
                            ));
                            continue;
                        };
                        match serde_json::from_str::<Value>(line) {
                            Ok(Value::Object(object)) => {
                                if let Some(method) = object.get("method").and_then(Value::as_str) {
                                    // A frame with `method` and an `id` is a
                                    // server-initiated request: it keeps waiting
                                    // until an answer arrives, which is
                                    // indistinguishable from a hang. Answer every
                                    // one of them; only `ping` and (when declared)
                                    // `roots/list` are served.
                                    match object.get("id") {
                                        Some(id) if !id.is_null() => {
                                            let reply = server_request_reply(method, id, reader_roots.as_deref());
                                            send_server_reply(
                                                &reader_replies,
                                                &reader_name,
                                                method,
                                                reply,
                                                &mut closed_reply_logged,
                                            );
                                        }
                                        _ => {
                                            // The list caches are invalidated in the
                                            // reader, before the notification reaches
                                            // the watcher: a frame that follows this one
                                            // must already see the stale cache cleared.
                                            if method == RESOURCES_LIST_CHANGED_NOTIFICATION {
                                                invalidate_list(&reader_resources);
                                            } else if method == PROMPTS_LIST_CHANGED_NOTIFICATION {
                                                invalidate_list(&reader_prompts);
                                            }
                                            let _ = reader_notifications.send(method.to_string());
                                        }
                                    }
                                    continue;
                                }
                                let response = serde_json::from_value::<JsonRpcResponse>(Value::Object(object));
                                match response {
                                    Ok(response) => {
                                        if let Some(id) = response.id {
                                            let mut pending = pending_clone.lock().await;
                                            if let Some(tx) = pending.remove(&id) {
                                                let _ = tx.send(response);
                                            }
                                        }
                                    }
                                    Err(err) => crate::logging::debug(&format!(
                                        "MCP [{}]: unparseable response: {}",
                                        reader_name, err
                                    )),
                                }
                            }
                            _ => {
                                let trimmed = line.trim();
                                if !trimmed.is_empty() {
                                    crate::logging::debug(&format!(
                                        "MCP [{}] non-JSON output: {}",
                                        reader_name, trimmed
                                    ));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        crate::logging::warn(&format!("MCP [{}] read error: {}", reader_name, e));
                        break;
                    }
                }
            }
            // Server can never reply now: drop in-flight senders, fail later requests fast.
            let mut pending = pending_clone.lock().await;
            closed_clone.store(true, Ordering::SeqCst);
            pending.clear();
            drop(pending);
            // Tell the connection watcher to run the reconnect ladder.
            let _ = reader_notifications.send(TRANSPORT_CLOSED_NOTIFICATION.to_string());
        });

        let handle = Self::new_handle(
            &name,
            config,
            pending,
            closed,
            writer_tx,
            resources,
            prompts,
            notifications,
            notifications_rx,
        );

        let mut client = Self {
            handle,
            backend: Backend::Stdio(child),
            resources: None,
        };

        if let Err(error) = client.initialize(roots.as_deref()).await {
            // A server that can't start says why on stderr, and its exit closes
            // that pipe, so the reader is about to be done.
            if client.handle.is_closed() {
                let drained = tokio::time::timeout(STDERR_DRAIN, &mut stderr_reader).await;
                crate::logging::debug(&format!("MCP [{name}]: stderr read to its end: {}", drained.is_ok()));
            }
            let said = last_words
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let failed = format!("MCP server '{name}' failed to initialize");
            return Err(error.context(if said.is_empty() {
                failed
            } else {
                format!("{failed}; it last wrote: {said}")
            }));
        }

        client
            .handle
            .refresh_tools()
            .await
            .with_context(|| format!("MCP server '{}' failed to list tools", name))?;

        crate::logging::info(&format!(
            "MCP: Connected to '{}' with {} tools",
            name,
            client.handle.tools().len()
        ));

        Ok(client)
    }

    #[allow(clippy::too_many_arguments)]
    fn new_handle(
        name: &str,
        config: &McpServerConfig,
        pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>>,
        closed: Arc<AtomicBool>,
        writer_tx: mpsc::Sender<String>,
        resources: Arc<std::sync::RwLock<Option<Vec<McpResourceDef>>>>,
        prompts: Arc<std::sync::RwLock<Option<Vec<McpPromptDef>>>>,
        notifications: mpsc::UnboundedSender<String>,
        notifications_rx: NotificationReceiver,
    ) -> McpHandle {
        McpHandle {
            name: name.to_string(),
            request_id: Arc::new(AtomicU64::new(1)),
            pending,
            closed,
            writer_tx,
            server_info: Arc::new(std::sync::RwLock::new(None)),
            capabilities: Arc::new(std::sync::RwLock::new(ServerCapabilities::default())),
            tools: Arc::new(std::sync::RwLock::new(Vec::new())),
            resources,
            prompts,
            request_timeout: request_timeout_for(config),
            notifications,
            notifications_rx,
        }
    }

    /// Bound discovery, authentication refresh, initialization, fallback and
    /// tool listing together. `timeout_secs` can extend legitimate tool calls,
    /// but must not turn connecting to a remote server into an indefinite wait.
    async fn connect_remote(
        name: String,
        config: &McpServerConfig,
        transport: RemoteTransport,
        roots: Option<Vec<McpRoot>>,
    ) -> Result<Self> {
        tokio::time::timeout(
            REMOTE_MCP_HANDSHAKE_TIMEOUT,
            Self::connect_remote_handshake(&name, config, transport, roots),
        )
        .await
        .with_context(|| format!("MCP server '{name}' connection timed out after 30s"))?
    }

    /// Connect to a remote (Streamable HTTP or legacy SSE) MCP server. A
    /// Streamable HTTP endpoint that rejects `initialize` with 400/404/405 is
    /// retried once as legacy SSE, mirroring the spec's backwards-compat rule.
    async fn connect_remote_handshake(
        name: &str,
        config: &McpServerConfig,
        transport: RemoteTransport,
        roots: Option<Vec<McpRoot>>,
    ) -> Result<Self> {
        crate::logging::info(&format!("MCP: Connecting to '{}' ({})", name, config.display_target()));
        let sse_roots = roots.clone();
        match Self::connect_remote_once(name, config, transport, roots).await {
            Ok(client) => Ok(client),
            Err((err, wants_sse)) if wants_sse && transport == RemoteTransport::StreamableHttp => {
                crate::logging::info(&format!(
                    "MCP: '{}' rejected Streamable HTTP ({:#}); retrying as legacy SSE",
                    name, err
                ));
                Self::connect_remote_once(name, config, RemoteTransport::LegacySse, sse_roots)
                    .await
                    .map_err(|(sse_err, _)| {
                        sse_err.context(format!(
                            "MCP server '{name}' failed over both Streamable HTTP ({err:#}) and SSE"
                        ))
                    })
            }
            Err((err, _)) => Err(err),
        }
    }

    async fn connect_remote_once(
        name: &str,
        config: &McpServerConfig,
        transport: RemoteTransport,
        roots: Option<Vec<McpRoot>>,
    ) -> std::result::Result<Self, (anyhow::Error, bool)> {
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>> = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let (writer_tx, writer_rx) = mpsc::channel::<String>(32);
        let (notifications, notifications_rx) = notification_channel();
        let resources: Arc<std::sync::RwLock<Option<Vec<McpResourceDef>>>> = Arc::new(std::sync::RwLock::new(None));
        let prompts: Arc<std::sync::RwLock<Option<Vec<McpPromptDef>>>> = Arc::new(std::sync::RwLock::new(None));
        let connection = super::remote::start(
            name,
            config,
            transport,
            super::remote::RemoteChannels {
                writer_rx,
                pending: Arc::clone(&pending),
                closed: Arc::clone(&closed),
                notifications: notifications.clone(),
                resources: Arc::clone(&resources),
                prompts: Arc::clone(&prompts),
                roots: roots.clone(),
            },
        )
        .await
        .map_err(|err| (err, false))?;

        let handle = Self::new_handle(
            name,
            config,
            pending,
            closed,
            writer_tx,
            resources,
            prompts,
            notifications,
            notifications_rx,
        );
        let mut client = Self {
            handle,
            backend: Backend::Remote(connection),
            resources: None,
        };

        if let Err(err) = client.initialize(roots.as_deref()).await {
            let wants_sse = matches!(&client.backend, Backend::Remote(c) if c.wants_sse_fallback());
            return Err((
                err.context(format!("MCP server '{name}' failed to initialize")),
                wants_sse,
            ));
        }
        client
            .handle
            .refresh_tools()
            .await
            .with_context(|| format!("MCP server '{name}' failed to list tools"))
            .map_err(|err| (err, false))?;

        crate::logging::info(&format!(
            "MCP: Connected to '{}' with {} tools",
            name,
            client.handle.tools().len()
        ));
        Ok(client)
    }

    /// Get a shareable handle to this client
    pub fn handle(&self) -> McpHandle {
        self.handle.clone()
    }

    /// Count a session-owned stdio server toward `session_id` while the client
    /// lives. Pooled, remote and package servers belong to no one session.
    pub(crate) fn count_toward(&mut self, session_id: &str, name: &str) {
        use crate::session_processes::{ToolProcessKind, register};
        if let Backend::Stdio(StdioChild::Direct(child)) = &self.backend
            && let Some(pid) = child.id().filter(|_| !session_id.is_empty())
        {
            self.resources = Some(register(session_id, pid, ToolProcessKind::Mcp, name));
        }
    }

    /// Initialize the MCP connection.
    ///
    /// `roots` is the root list this connection will serve for `roots/list`.
    /// Passing `None` declares no `roots` capability, so the server has no
    /// reason to ask and the client never claims what it would refuse.
    async fn initialize(&mut self, roots: Option<&[McpRoot]>) -> Result<()> {
        // Remote servers get the newest revision we speak; older servers
        // answer with the version they support, which is fine because horon-agent
        // only uses methods common to every revision.
        let protocol_version = match &self.backend {
            Backend::Stdio(_) => "2024-11-05",
            Backend::Remote(connection) if connection.is_legacy() => "2024-11-05",
            Backend::Remote(_) => "2025-06-18",
        };
        let params = InitializeParams {
            protocol_version: protocol_version.to_string(),
            capabilities: ClientCapabilities::for_roots(roots),
            client_info: ClientInfo {
                name: "horon-agent".to_string(),
                version: horon_agent_build_meta::pkg_version().to_string(),
            },
        };

        let response = self
            .handle
            .request("initialize", Some(serde_json::to_value(params)?))
            .await?;

        {
            let result = response.result.context("MCP initialize response has no result")?;
            let init_result: InitializeResult = serde_json::from_value(result)?;
            if let Backend::Remote(connection) = &self.backend {
                if !matches!(
                    init_result.protocol_version.as_str(),
                    "2024-11-05" | "2025-03-26" | "2025-06-18"
                ) {
                    anyhow::bail!(
                        "MCP server negotiated unsupported protocol version: {}",
                        init_result.protocol_version
                    );
                }
                connection.set_protocol_version(&init_result.protocol_version);
            }
            *self
                .handle
                .server_info
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = init_result.server_info;
            *self
                .handle
                .capabilities
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = init_result.capabilities;
        }

        // Send initialized notification
        let notif = JsonRpcNotification::new("notifications/initialized", None);
        let msg = serde_json::to_string(&notif)? + "\n";
        self.handle.writer_tx.send(msg).await?;

        Ok(())
    }

    /// Check if server is still running
    pub fn is_running(&mut self) -> bool {
        match &mut self.backend {
            Backend::Stdio(child) => child.is_running(),
            Backend::Remote(connection) => connection.is_running(),
        }
    }

    /// Whether this client talks to a remote server.
    pub fn is_remote(&self) -> bool {
        matches!(self.backend, Backend::Remote(_))
    }

    /// Shutdown the server
    pub async fn shutdown(&mut self) {
        match &mut self.backend {
            Backend::Stdio(child) => {
                // Non-blocking: a wedged child's full stdin queue must not stall reload.
                let msg = "{\"jsonrpc\":\"2.0\",\"method\":\"shutdown\"}\n".to_string();
                drop(self.handle.writer_tx.try_send(msg));
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                child.stop();
            }
            Backend::Remote(connection) => connection.shutdown().await,
        }
        let mut pending = self.handle.pending.lock().await;
        self.handle.closed.store(true, Ordering::SeqCst);
        pending.clear();
        drop(pending);
        self.resources = None;
    }

    // Accessors that delegate to the shared handle, so a caller holding the
    // client does not reach into it.

    pub fn name(&self) -> &str {
        &self.handle.name
    }

    pub fn server_info(&self) -> Option<ServerInfo> {
        self.handle.server_info()
    }

    pub fn tools(&self) -> Vec<McpToolDef> {
        self.handle.tools()
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<ToolCallResult> {
        self.handle.call_tool(name, arguments).await
    }

    pub async fn refresh_tools(&self) -> Result<()> {
        self.handle.refresh_tools().await
    }
}

/// Secrets that an MCP child must not receive merely because horon-agent has them.
///
/// This intentionally applies only to inherited values. A server can still be
/// given any of these names through `McpServerConfig::env`.
fn is_sensitive_inherited_env_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    key.ends_with("_API_KEY")
        || key.ends_with("_ACCESS_TOKEN")
        || key.ends_with("_AUTH_TOKEN")
        || matches!(
            key.as_str(),
            "AWS_ACCESS_KEY_ID"
                | "AWS_SECRET_ACCESS_KEY"
                | "AWS_SESSION_TOKEN"
                | "AZURE_CLIENT_SECRET"
                | "GOOGLE_APPLICATION_CREDENTIALS"
        )
}

fn mcp_child_env(
    mut inherited: HashMap<String, String>,
    explicit: &HashMap<String, String>,
) -> HashMap<String, String> {
    inherited.retain(|key, _| !is_sensitive_inherited_env_key(key));
    inherited.extend(explicit.clone());
    inherited
}

impl Drop for McpClient {
    fn drop(&mut self) {
        // A supervised child is stopped by the process that owns it: dropping
        // its `PackageProcess` terminates the package's own process group, so
        // this connection signals nothing there.
        if let Backend::Stdio(StdioChild::Direct(child)) = &mut self.backend {
            let _ = child.start_kill();
        }
    }
}

#[cfg(all(test, unix))]
#[path = "client_tests.rs"]
mod tests;
