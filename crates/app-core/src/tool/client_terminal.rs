//! Foreground `bash` runs handed to the ACP client's terminal.
//!
//! The client owns the process, so the whole exchange is
//! `terminal/create` -> `terminal/wait_for_exit` -> `terminal/output` ->
//! `terminal/release` (spec Terminals). `wait_for_exit` carries the call's own
//! deadline: when it expires the command is killed instead of promoted to a
//! background task, because a terminal that lives in the editor cannot be
//! followed from the daemon.
//!
//! Release is unconditional. Every path that created a terminal goes through
//! [`ReleaseOnDrop`], which sends the release itself when the tool finishes and
//! sends it from a detached task when the turn is cancelled mid-wait and this
//! code's future is dropped.

use crate::tool::client_bridge::ClientBridge;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Deadline for the short control requests (`create`, `output`, `kill`,
/// `release`). The command's deadline is the caller's timeout; this only bounds
/// a client that stops answering a control message.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);

/// One foreground call as the client's terminal needs it.
pub(super) struct TerminalRequest<'a> {
    /// The command text, already wrapped by the caller (session cwd capture,
    /// repository cargo wrapper) exactly as the local spawner would run it.
    pub command: String,
    pub cwd: Option<&'a Path>,
    pub env: Vec<(String, String)>,
    pub output_byte_limit: usize,
    /// The call's deadline, measured on `terminal/wait_for_exit`.
    pub timeout: Duration,
    /// The same deadline in milliseconds, for the timeout text.
    pub timeout_ms: u64,
    pub tool_call_id: Option<String>,
}

/// What the client's terminal reported, before the caller formats it.
pub(super) struct TerminalOutcome {
    pub output: String,
    pub truncated: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    /// `Some(timeout_ms)` when the command outlived its deadline and was killed.
    pub timed_out_ms: Option<u64>,
}

/// JSON-RPC cancellation error code returned when an ACP turn withdraws an open
/// client request (`session/cancel` or `$/cancel_request`).
const JSONRPC_REQUEST_CANCELLED: i64 = -32800;

/// Result of asking the ACP client to create a terminal.
pub(super) enum CreateTerminal {
    /// The client created a terminal and returned its id.
    Created(String),
    /// The turn was cancelled before or during creation; do not fall back to
    /// running the cancelled command locally.
    Cancelled(anyhow::Error),
    /// The client refused or could not create a terminal; the caller may run
    /// the command locally instead.
    Unavailable(anyhow::Error),
}

/// Ask the client to start the command.
///
/// An unavailability failure means the client cannot serve a terminal for this
/// call, and the caller runs the command locally instead; no release is owed,
/// because no terminal exists as far as this side knows. A cancellation
/// (`-32800`) surfaces directly so a cancelled turn never falls back to local
/// execution.
pub(super) async fn create(bridge: &ClientBridge, request: &TerminalRequest<'_>) -> CreateTerminal {
    let env: Vec<Value> = request
        .env
        .iter()
        .map(|(name, value)| json!({"name": name, "value": value}))
        .collect();
    let mut params = json!({
        "command": "bash",
        "args": ["-c", request.command],
        "env": env,
        "outputByteLimit": request.output_byte_limit,
    });
    if let Some(cwd) = request.cwd {
        // The spec requires an absolute cwd; the local spawner would accept a
        // relative one and resolve it against the daemon's own directory.
        params["cwd"] = json!(absolute(cwd));
    }
    let (request_id, answer) = match bridge
        .call_answer("terminal/create", params, request.tool_call_id.clone(), CONTROL_TIMEOUT)
        .await
    {
        Ok(reply) => reply,
        Err(error) => return CreateTerminal::Unavailable(error),
    };
    match answer {
        Ok(value) => match value.get("terminalId").and_then(Value::as_str).map(str::to_string) {
            Some(terminal_id) => CreateTerminal::Created(terminal_id),
            None => CreateTerminal::Unavailable(anyhow!(
                "the ACP client answered terminal/create without a terminalId: {value}"
            )),
        },
        Err(error) if error.code == JSONRPC_REQUEST_CANCELLED => CreateTerminal::Cancelled(anyhow!(
            "client request `{request_id}` cancelled ({}): {}",
            error.code,
            error.message
        )),
        Err(error) => CreateTerminal::Unavailable(anyhow!(
            "client request `{request_id}` failed with error {}: {}",
            error.code,
            error.message
        )),
    }
}

fn absolute(path: &Path) -> std::path::PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Wait for the command, read what it produced, and release the terminal.
pub(super) async fn run(
    bridge: Arc<ClientBridge>,
    terminal_id: String,
    request: &TerminalRequest<'_>,
) -> Result<TerminalOutcome> {
    let mut release = ReleaseOnDrop::arm(Arc::clone(&bridge), terminal_id.clone());
    let outcome = wait_and_collect(&bridge, &terminal_id, request, &mut release).await;
    release.finish().await;
    outcome
}

async fn wait_and_collect(
    bridge: &ClientBridge,
    terminal_id: &str,
    request: &TerminalRequest<'_>,
    release: &mut ReleaseOnDrop,
) -> Result<TerminalOutcome> {
    // The answer deadline is longer than the command's so that the command's own
    // deadline below is what decides a timeout; a client answering a moment
    // before it still lands in the success branch.
    let waited = tokio::time::timeout(
        request.timeout,
        bridge.call(
            "terminal/wait_for_exit",
            json!({"terminalId": terminal_id}),
            None,
            request.timeout + CONTROL_TIMEOUT,
        ),
    )
    .await;

    match waited {
        Ok(Ok(value)) => {
            release.mark_stopped();
            let exit = ExitStatus::from_value(&value);
            collect(bridge, terminal_id, Some(exit), None).await
        }
        Ok(Err(error)) => Err(error.context("the ACP client terminal could not report the command's exit")),
        Err(_) => {
            // Outlived the deadline: kill first, then read what it managed to
            // print, so the model sees why it hung instead of only that it did.
            if let Err(error) = bridge
                .call(
                    "terminal/kill",
                    json!({"terminalId": terminal_id}),
                    None,
                    CONTROL_TIMEOUT,
                )
                .await
            {
                crate::logging::debug(&format!("[bash] ACP client terminal/kill on timeout failed: {error:#}"));
            }
            release.mark_stopped();
            match collect(bridge, terminal_id, None, Some(request.timeout_ms)).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    crate::logging::warn(&format!(
                        "[bash] ACP client terminal output after a kill failed: {error:#}"
                    ));
                    Ok(TerminalOutcome {
                        output: String::new(),
                        truncated: false,
                        exit_code: None,
                        signal: None,
                        timed_out_ms: Some(request.timeout_ms),
                    })
                }
            }
        }
    }
}

async fn collect(
    bridge: &ClientBridge,
    terminal_id: &str,
    exit: Option<ExitStatus>,
    timed_out_ms: Option<u64>,
) -> Result<TerminalOutcome> {
    let answer = bridge
        .call(
            "terminal/output",
            json!({"terminalId": terminal_id}),
            None,
            CONTROL_TIMEOUT,
        )
        .await?;
    let exit = match exit {
        Some(exit) => Some(exit),
        None => answer.get("exitStatus").map(ExitStatus::from_value),
    };
    Ok(TerminalOutcome {
        output: answer
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        truncated: answer.get("truncated").and_then(Value::as_bool).unwrap_or(false),
        exit_code: exit.as_ref().and_then(|exit| exit.code),
        signal: exit.and_then(|exit| exit.signal),
        timed_out_ms,
    })
}

struct ExitStatus {
    code: Option<i32>,
    signal: Option<String>,
}

impl ExitStatus {
    fn from_value(value: &Value) -> Self {
        Self {
            code: value
                .get("exitCode")
                .and_then(Value::as_i64)
                .and_then(|code| i32::try_from(code).ok()),
            signal: value.get("signal").and_then(Value::as_str).map(str::to_string),
        }
    }
}

/// Hands the terminal back exactly once: inline on the normal path, from a
/// detached task when the future is dropped by a cancelled turn. When the
/// command has not yet exited or been killed, `terminal/kill` precedes
/// `terminal/release` so strict ACP clients never release a running terminal.
struct ReleaseOnDrop {
    bridge: Arc<ClientBridge>,
    terminal_id: String,
    needs_kill: bool,
    armed: bool,
}

impl ReleaseOnDrop {
    fn arm(bridge: Arc<ClientBridge>, terminal_id: String) -> Self {
        Self {
            bridge,
            terminal_id,
            needs_kill: true,
            armed: true,
        }
    }

    fn mark_stopped(&mut self) {
        self.needs_kill = false;
    }

    fn spawn_cleanup(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        if !self.armed {
            return None;
        }
        self.armed = false;
        // Without a runtime the process is shutting down and the client
        // connection goes with it, so there is nobody left to release to.
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return None;
        };
        let bridge = Arc::clone(&self.bridge);
        let terminal_id = std::mem::take(&mut self.terminal_id);
        let needs_kill = self.needs_kill;
        Some(handle.spawn(async move {
            cleanup_terminal(&bridge, &terminal_id, needs_kill).await;
        }))
    }

    async fn finish(mut self) {
        // Spawn cleanup before awaiting its JoinHandle so dropping `finish()`
        // mid-cleanup (e.g. a cancelled turn aborting the tool future while
        // `terminal/kill` is in flight) detaches the task instead of skipping
        // `terminal/release`.
        if let Some(task) = self.spawn_cleanup()
            && let Err(error) = task.await
        {
            crate::logging::debug(&format!("[bash] ACP client terminal cleanup task failed: {error}"));
        }
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        drop(self.spawn_cleanup());
    }
}

async fn cleanup_terminal(bridge: &ClientBridge, terminal_id: &str, kill_first: bool) {
    if kill_first
        && let Err(error) = bridge
            .call(
                "terminal/kill",
                json!({"terminalId": terminal_id}),
                None,
                CONTROL_TIMEOUT,
            )
            .await
    {
        crate::logging::debug(&format!(
            "[bash] ACP client terminal/kill before release failed: {error:#}"
        ));
    }
    if let Err(error) = bridge
        .call(
            "terminal/release",
            json!({"terminalId": terminal_id}),
            None,
            CONTROL_TIMEOUT,
        )
        .await
    {
        crate::logging::debug(&format!("[bash] ACP client terminal/release failed: {error:#}"));
    }
}
