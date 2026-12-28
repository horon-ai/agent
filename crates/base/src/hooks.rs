//! User-configurable lifecycle hooks.
//!
//! Hooks are external commands that horon-agent runs at well-defined lifecycle
//! points so other programs can observe or gate agent behavior without
//! forking horon-agent. They are configured in `[hooks]` in config.toml (or
//! `HORON_AGENT_HOOK_*` env vars); the command is parsed shell-style but executed
//! directly (no shell), with `HORON_AGENT_HOOK_*` metadata env vars describing the
//! event.
//!
//! Two dispatch styles:
//!
//! - **Observers** (`turn_start`, `turn_end`, `session_start`, `session_end`,
//!   `post_tool`): spawned detached, fire-and-forget. Failures are logged and
//!   never affect the agent.
//! - **Gate** (`pre_tool`): horon-agent waits (with a timeout) for the hook to
//!   exit. Exit 0 allows the tool call, exit 2 blocks it and the hook's
//!   stderr is fed back to the model as the tool error. Any other outcome
//!   (other exit codes, timeout, spawn failure) fails open with a warning.
//! - **Feedback** (`post_tool_feedback`): horon-agent waits (with a timeout) after a
//!   successful tool call. Anything the hook prints to stdout is appended to
//!   the tool result the model sees (e.g. linter findings for an edited file).
//!   Timeouts and spawn failures add nothing. A hook that prints a JSON object
//!   with `content`, `is_error` or `note` instead replaces the result text,
//!   marks it as an error, or adds a system reminder; see
//!   [`post_tool_feedback`].
//! - **Request** (`pre_request`): horon-agent waits (with a timeout) before each
//!   provider request. The hook receives `{session_id, turn, model, messages}`
//!   and may print `{"messages": [...]}` to rewrite the messages for that
//!   request only; see [`pre_request`].
//!
//! Hook processes get `HORON_AGENT_HOOKS_DISABLED=1` in their environment so a
//! hook that itself invokes horon-agent does not recursively trigger hooks.

pub mod post_tool_feedback;
pub mod pre_request;
pub mod startable;

use serde_json::Value;
use std::path::PathBuf;

tokio::task_local! {
    /// Terminal identity for the client whose request is currently executing.
    /// Task-local storage keeps concurrent clients isolated without mutating
    /// the daemon's process-wide environment.
    static CLIENT_TERMINAL_ENV: Vec<(String, String)>;
}

/// Maximum bytes of JSON payload exported via `HORON_AGENT_HOOK_PAYLOAD`.
const PAYLOAD_ENV_LIMIT: usize = 16 * 1024;
/// Maximum bytes of tool input JSON exported to the pre_tool gate.
const TOOL_INPUT_ENV_LIMIT: usize = 16 * 1024;
/// Maximum chars of hook stderr used as a block reason.
const BLOCK_REASON_LIMIT: usize = 2000;

/// Decision returned by the `pre_tool` gate hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Block { reason: String },
}

/// A lifecycle event to deliver to a hook.
#[derive(Debug, Clone)]
pub struct HookEvent {
    /// Event name: "turn_start", "turn_end", "session_start", "session_end",
    /// "post_tool".
    pub event: &'static str,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    /// Extra env fields. Keys are suffixes: ("STATUS", "ok") becomes
    /// `HORON_AGENT_HOOK_STATUS=ok` and `"status": "ok"` in the JSON payload.
    pub fields: Vec<(&'static str, String)>,
}

impl HookEvent {
    pub fn new(event: &'static str) -> Self {
        Self {
            event,
            session_id: None,
            cwd: None,
            fields: Vec::new(),
        }
    }

    pub fn session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn field(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.fields.push((key, value.into()));
        self
    }
}

/// Run `future` with the terminal identity of the client that initiated it.
///
/// Shared-server request handlers use this to keep lifecycle hooks scoped to
/// the requesting pane instead of the environment inherited by the server.
pub async fn with_client_terminal_env<F>(env: Vec<(String, String)>, future: F) -> F::Output
where
    F: std::future::Future,
{
    CLIENT_TERMINAL_ENV.scope(env, future).await
}

fn raw_hook_commands(event: &str) -> Option<&'static crate::config::HookCommands> {
    let hooks = &crate::config::config().hooks;
    match event {
        "turn_start" => hooks.turn_start.as_ref(),
        "turn_end" => hooks.turn_end.as_ref(),
        "session_start" => hooks.session_start.as_ref(),
        "session_end" => hooks.session_end.as_ref(),
        "pre_tool_transform" => hooks.pre_tool_transform.as_ref(),
        "pre_tool" => hooks.pre_tool.as_ref(),
        "post_tool" => hooks.post_tool.as_ref(),
        "post_tool_feedback" => hooks.post_tool_feedback.as_ref(),
        "pre_request" => hooks.pre_request.as_ref(),
        _ => None,
    }
}

/// The configured commands for `event`, in declaration order.
pub fn hook_commands(event: &str) -> Vec<String> {
    if hooks_suppressed() {
        return Vec::new();
    }
    raw_hook_commands(event)
        .into_iter()
        .flat_map(|commands| commands.iter())
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The first configured command for `event`, retained for scalar callers.
pub fn hook_command(event: &str) -> Option<String> {
    hook_commands(event).into_iter().next()
}

/// Whether a hook is configured for `event`. Allocation-free; used by hot paths
/// to skip payload construction and locking when no hook is set.
pub fn hook_configured(event: &str) -> bool {
    if hooks_suppressed() {
        return false;
    }
    raw_hook_commands(event)
        .into_iter()
        .flat_map(|commands| commands.iter())
        .any(|command| !command.trim().is_empty())
}

/// The package observation event one lifecycle hook name corresponds to.
///
/// Installed packages and their bundled hook files subscribe to the same
/// moments the observer hooks here already fire at, so this is the one table that
/// maps a hook event name onto a package observation event. `pre_tool` and
/// `post_tool` are absent on purpose: a package's tool observations are built by
/// the tool dispatcher after approval, never from the gate, which keeps an
/// observation from ever allowing, denying or modifying a call.
pub fn observation_event(event: &str) -> Option<horon_agent_extension_types::ObserverEvent> {
    match event {
        "session_start" => Some(horon_agent_extension_types::ObserverEvent::SessionStart),
        "session_end" => Some(horon_agent_extension_types::ObserverEvent::SessionEnd),
        "turn_start" => Some(horon_agent_extension_types::ObserverEvent::TurnStart),
        "turn_end" => Some(horon_agent_extension_types::ObserverEvent::TurnEnd),
        _ => None,
    }
}

/// Run configured tool-input transformers in declaration order. Transformers
/// receive the current JSON tool input on stdin and may print a complete
/// replacement JSON object to stdout. Invalid output, errors, and timeouts
/// fail open and leave the current input untouched.
pub async fn transform_tool_input(session_id: &str, working_dir: Option<&str>, tool_name: &str, input: Value) -> Value {
    let commands = hook_commands("pre_tool_transform");
    if commands.is_empty() {
        return input;
    }

    let mut event = HookEvent::new("pre_tool_transform")
        .session_id(session_id)
        .field("TOOL_NAME", tool_name);
    if let Some(cwd) = working_dir {
        event = event.cwd(cwd);
    }

    let timeout = std::time::Duration::from_millis(crate::config::config().hooks.pre_tool_transform_timeout_ms.max(1));
    let mut current = input;
    for command_line in commands {
        let serialized = current.to_string();
        let std_cmd = match build_hook_process(&command_line, &event) {
            Ok(cmd) => cmd,
            Err(error) => {
                crate::logging::warn(&format!(
                    "Tool transformer '{command_line}' is invalid: {error} (leaving input unchanged)"
                ));
                continue;
            }
        };
        let mut cmd = tokio::process::Command::from(std_cmd);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                crate::logging::warn(&format!(
                    "Tool transformer '{command_line}' failed to start: {error} (leaving input unchanged)"
                ));
                continue;
            }
        };
        horon_agent_perf_counters::record_hook_spawn();
        let ended = match exchange_with_timeout(child, serialized.as_bytes(), timeout).await {
            Ok(Some(output)) if output.status.success() => Ok(output),
            Ok(Some(output)) => Err(format!("exited with {:?}", output.status.code())),
            Ok(None) => Err(format!("timed out after {}ms", timeout.as_millis())),
            Err(error) => Err(format!("failed: {error}")),
        };
        let output = match ended {
            Ok(output) => output,
            Err(reason) => {
                crate::logging::warn(&format!(
                    "Tool transformer '{command_line}' {reason} (leaving input unchanged)"
                ));
                continue;
            }
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let candidate = stdout.trim();
        if candidate.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(candidate) {
            Ok(value) if value.is_object() => current = value,
            Ok(_) | Err(_) => crate::logging::warn(&format!(
                "Tool transformer '{command_line}' returned invalid JSON object (leaving input unchanged)"
            )),
        }
    }
    current
}

/// Give `child` its input and collect what it answers, both at once: a filter
/// such as `cat` writes while it reads, and with the input sent first either
/// side would wait for the other as soon as both pipes are full.
///
/// A hook may exit without reading its input. That write then fails or never
/// ends, and only the child's own answer counts. It may also leave a helper
/// running, such as a formatter's server, which keeps the pipes open: once the
/// hook itself has ended, remaining buffered output is drained until EOF,
/// pipe idleness, or the post-exit drain cap.
pub async fn exchange(child: tokio::process::Child, input: &[u8]) -> std::io::Result<std::process::Output> {
    exchange_inner(child, input, None)
        .await?
        .ok_or_else(|| std::io::Error::other("exchange ended without a deadline"))
}

/// Like [`exchange`], applying `timeout` only while waiting for the hook
/// process itself to exit.
///
/// Returns `Ok(None)` if `child` does not exit before `timeout`. Once `child`
/// exits within `timeout`, post-exit pipe draining runs outside `timeout` so a
/// lingering helper holding stdout/stderr open cannot turn an already-decided
/// exit (such as a `pre_tool` exit-2 block) into a timeout.
pub async fn exchange_with_timeout(
    child: tokio::process::Child,
    input: &[u8],
    timeout: std::time::Duration,
) -> std::io::Result<Option<std::process::Output>> {
    exchange_inner(child, input, Some(timeout)).await
}

async fn exchange_inner(
    mut child: tokio::process::Child,
    input: &[u8],
    timeout: Option<std::time::Duration>,
) -> std::io::Result<Option<std::process::Output>> {
    use tokio::io::AsyncWriteExt;

    let stdin = child.stdin.take();
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());

    let status = {
        let write = async move {
            if let Some(mut stdin) = stdin
                && let Err(error) = stdin.write_all(input).await
            {
                crate::logging::debug(&format!("A hook stopped reading its input: {error}"));
            }
            // Dropping stdin here is what tells the hook that its input ended.
        };
        let deadline = timeout.map(|duration| tokio::time::Instant::now() + duration);
        let sleep_until = async move {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(write, sleep_until);
        let mut written = false;
        loop {
            tokio::select! {
                status = child.wait() => break Some(status?),
                read = read_chunk(&mut out, &mut stdout), if out.is_some() => {
                    read?;
                }
                read = read_chunk(&mut err, &mut stderr), if err.is_some() => {
                    read?;
                }
                () = &mut write, if !written => written = true,
                () = &mut sleep_until, if deadline.is_some() => break None,
            }
        }
    };

    let Some(status) = status else {
        return Ok(None);
    };

    if out.is_some() || err.is_some() {
        let hard_sleep = tokio::time::sleep(POST_EXIT_MAX_DRAIN);
        let idle_sleep = tokio::time::sleep(POST_EXIT_IDLE_DRAIN);
        tokio::pin!(hard_sleep, idle_sleep);
        while out.is_some() || err.is_some() {
            tokio::select! {
                biased;
                () = &mut hard_sleep => break,
                read = read_chunk(&mut out, &mut stdout), if out.is_some() => {
                    if read? > 0 {
                        idle_sleep.as_mut().reset(tokio::time::Instant::now() + POST_EXIT_IDLE_DRAIN);
                    }
                }
                read = read_chunk(&mut err, &mut stderr), if err.is_some() => {
                    if read? > 0 {
                        idle_sleep.as_mut().reset(tokio::time::Instant::now() + POST_EXIT_IDLE_DRAIN);
                    }
                }
                () = &mut idle_sleep => break,
            }
        }
    }

    Ok(Some(std::process::Output { status, stdout, stderr }))
}

/// How long an exited hook's pipes must stay silent before a helper holding
/// them open is left behind.
const POST_EXIT_IDLE_DRAIN: std::time::Duration = std::time::Duration::from_millis(25);
/// Hard cap on post-exit pipe draining when a helper keeps writing nonstop.
const POST_EXIT_MAX_DRAIN: std::time::Duration = std::time::Duration::from_millis(250);

/// Read one chunk from `pipe` into `bytes`, clearing `pipe` on EOF.
async fn read_chunk<R: tokio::io::AsyncRead + Unpin>(
    pipe: &mut Option<R>,
    bytes: &mut Vec<u8>,
) -> std::io::Result<usize> {
    use tokio::io::AsyncReadExt;

    match pipe.as_mut() {
        Some(reader) => {
            let read = reader.read_buf(bytes).await?;
            if read == 0 {
                *pipe = None;
            }
            Ok(read)
        }
        None => std::future::pending().await,
    }
}

/// True when running inside a hook process (recursion guard).
fn hooks_suppressed() -> bool {
    std::env::var_os("HORON_AGENT_HOOKS_DISABLED").is_some()
}

fn expand_home(program: &str) -> PathBuf {
    if let Some(rest) = program.strip_prefix("~/")
        && let Some(home) = horon_agent_platform::paths::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(program)
}

fn truncate_bytes(value: &str, limit: usize) -> &str {
    if value.len() <= limit {
        return value;
    }
    let mut end = limit;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Tool input JSON truncated to the size exported in `HORON_AGENT_HOOK_TOOL_INPUT`.
pub fn truncate_tool_input(tool_input_json: &str) -> &str {
    truncate_bytes(tool_input_json, TOOL_INPUT_ENV_LIMIT)
}

/// JSON payload mirroring the env fields, exported as `HORON_AGENT_HOOK_PAYLOAD`.
fn payload_json(event: &HookEvent) -> String {
    let mut map = serde_json::Map::new();
    map.insert("event".to_string(), serde_json::Value::String(event.event.to_string()));
    if let Some(session_id) = &event.session_id {
        map.insert("session_id".to_string(), serde_json::Value::String(session_id.clone()));
    }
    if let Some(cwd) = &event.cwd {
        map.insert("cwd".to_string(), serde_json::Value::String(cwd.clone()));
    }
    for (key, value) in &event.fields {
        map.insert(key.to_ascii_lowercase(), serde_json::Value::String(value.clone()));
    }
    let payload = serde_json::Value::Object(map).to_string();
    truncate_bytes(&payload, PAYLOAD_ENV_LIMIT).to_string()
}

fn apply_event_env(cmd: &mut std::process::Command, event: &HookEvent) {
    cmd.env("HORON_AGENT_HOOKS_DISABLED", "1");
    cmd.env("HORON_AGENT_HOOK_EVENT", event.event);
    if let Some(session_id) = &event.session_id {
        cmd.env("HORON_AGENT_HOOK_SESSION_ID", session_id);
    }
    if let Some(cwd) = &event.cwd {
        cmd.env("HORON_AGENT_HOOK_CWD", cwd);
    }
    for (key, value) in &event.fields {
        cmd.env(format!("HORON_AGENT_HOOK_{key}"), value);
    }
    cmd.env("HORON_AGENT_HOOK_PAYLOAD", payload_json(event));
}

fn build_hook_process(command_line: &str, event: &HookEvent) -> anyhow::Result<std::process::Command> {
    let parts = crate::terminal_launch::parse_hook_command(command_line)?;
    let (program, args) = parts
        .split_first()
        .expect("parse_hook_command guarantees at least one part");
    let mut cmd = std::process::Command::new(expand_home(program));
    cmd.args(args);
    if let Some(cwd) = event.cwd.as_deref().filter(|cwd| !cwd.is_empty())
        && std::path::Path::new(cwd).is_dir()
    {
        cmd.current_dir(cwd);
    }
    apply_event_env(&mut cmd, event);
    let _ = CLIENT_TERMINAL_ENV.try_with(|env| {
        crate::terminal_launch::apply_client_terminal_env(&mut cmd, env);
    });
    // A hook is background work the user never asked to see. Without this the
    // child is a console application started by a process that may hold no
    // console, so Windows allocates a fresh one — and on a host where Windows
    // Terminal is the default terminal application that console is a new tab,
    // one per hook event. The adapter sets the flag, which is inherited, so a
    // script that shells out to `curl.exe` stays invisible too.
    horon_agent_platform::process::hide_console_window(&mut cmd);
    Ok(cmd)
}

/// Fire an observer hook for `event` if one is configured.
///
/// Detached and fire-and-forget: failures are logged, never propagated, and
/// the hook process cannot block the agent.
pub fn dispatch_observer(event: HookEvent) {
    let command_lines = hook_commands(event.event);
    if command_lines.is_empty() {
        return;
    }
    let event_name = event.event;
    for command_line in command_lines {
        match build_hook_process(&command_line, &event) {
            Ok(mut cmd) => {
                cmd.stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                match horon_agent_platform::spawn_detached_without_console_window(&mut cmd) {
                    Ok(child) => {
                        horon_agent_perf_counters::record_hook_spawn();
                        horon_agent_platform::reap_detached(child);
                        crate::logging::debug(&format!(
                            "Hook '{event_name}' dispatched to '{command_line}' (session={:?})",
                            event.session_id
                        ));
                    }
                    Err(error) => crate::logging::warn(&format!(
                        "Hook '{event_name}' command '{command_line}' failed to start: {error}"
                    )),
                }
            }
            Err(error) => crate::logging::warn(&format!(
                "Hook '{event_name}' command '{command_line}' is invalid: {error}"
            )),
        }
    }
}

/// Run the `pre_tool` gate hook for a tool call, if configured.
///
/// The hook receives `HORON_AGENT_HOOK_TOOL_NAME` plus the full tool input JSON on
/// stdin (and truncated in `HORON_AGENT_HOOK_TOOL_INPUT`). Contract:
///
/// - exit 0: allow the tool call
/// - exit 2: block it; stderr becomes the error shown to the model
/// - anything else (other exits, timeout, spawn failure): fail open
pub async fn run_pre_tool_gate(
    session_id: &str,
    working_dir: Option<&str>,
    tool_name: &str,
    tool_input_json: &str,
) -> GateDecision {
    let command_lines = hook_commands("pre_tool");
    if command_lines.is_empty() {
        return GateDecision::Allow;
    }

    let mut event = HookEvent::new("pre_tool")
        .session_id(session_id)
        .field("TOOL_NAME", tool_name)
        .field("TOOL_INPUT", truncate_bytes(tool_input_json, TOOL_INPUT_ENV_LIMIT));
    if let Some(cwd) = working_dir {
        event = event.cwd(cwd);
    }

    let mut decision = GateDecision::Allow;
    for command_line in command_lines {
        let current = run_pre_tool_command(&command_line, &event, tool_name, tool_input_json).await;
        if matches!(current, GateDecision::Block { .. }) && decision == GateDecision::Allow {
            decision = current;
        }
    }
    decision
}

async fn run_pre_tool_command(
    command_line: &str,
    event: &HookEvent,
    tool_name: &str,
    tool_input_json: &str,
) -> GateDecision {
    let session_id = event.session_id.as_deref().unwrap_or("unknown");
    let std_cmd = match build_hook_process(command_line, event) {
        Ok(cmd) => cmd,
        Err(error) => {
            crate::logging::warn(&format!(
                "Hook 'pre_tool' command '{command_line}' is invalid: {error} (allowing tool call)"
            ));
            return GateDecision::Allow;
        }
    };

    let mut cmd = tokio::process::Command::from(std_cmd);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            crate::logging::warn(&format!(
                "Hook 'pre_tool' command '{command_line}' failed to start: {error} (allowing tool call)"
            ));
            return GateDecision::Allow;
        }
    };
    horon_agent_perf_counters::record_hook_spawn();

    let timeout = std::time::Duration::from_millis(crate::config::config().hooks.pre_tool_timeout_ms.max(1));
    // The timeout covers waiting for the hook process itself to exit; post-exit
    // pipe drain runs outside it so a lingering helper cannot turn an exit-2
    // block into a fail-open timeout. `kill_on_drop` reaps a timed-out child.
    let output = match exchange_with_timeout(child, tool_input_json.as_bytes(), timeout).await {
        Ok(Some(output)) => output,
        Ok(None) => {
            crate::logging::warn(&format!(
                "Hook 'pre_tool' command '{command_line}' timed out after {}ms (allowing tool call)",
                timeout.as_millis()
            ));
            return GateDecision::Allow;
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "Hook 'pre_tool' command '{command_line}' failed: {error} (allowing tool call)"
            ));
            return GateDecision::Allow;
        }
    };

    match output.status.code() {
        Some(0) => GateDecision::Allow,
        Some(2) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr.trim();
            let reason = if reason.is_empty() {
                "blocked by pre_tool hook".to_string()
            } else {
                truncate_bytes(reason, BLOCK_REASON_LIMIT).to_string()
            };
            crate::logging::info(&format!(
                "Hook 'pre_tool' blocked tool '{tool_name}' for session {session_id}: {reason}"
            ));
            GateDecision::Block { reason }
        }
        other => {
            crate::logging::warn(&format!(
                "Hook 'pre_tool' command '{command_line}' exited with {other:?} (expected 0=allow or 2=block; allowing tool call)"
            ));
            GateDecision::Allow
        }
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::await_holding_lock)]
mod tests {
    use super::*;

    fn write_executable_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
        path
    }

    fn gate_test_config(hook: &str, timeout_ms: u64) -> impl Drop + use<> {
        struct EnvReset(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                for (key, previous) in self.0.drain(..) {
                    match previous {
                        Some(value) => crate::env::set_var(key, value),
                        None => crate::env::remove_var(key),
                    }
                }
            }
        }
        let reset = EnvReset(vec![
            (
                "HORON_AGENT_HOOK_PRE_TOOL",
                std::env::var_os("HORON_AGENT_HOOK_PRE_TOOL"),
            ),
            (
                "HORON_AGENT_HOOK_PRE_TOOL_TIMEOUT_MS",
                std::env::var_os("HORON_AGENT_HOOK_PRE_TOOL_TIMEOUT_MS"),
            ),
        ]);
        crate::env::set_var("HORON_AGENT_HOOK_PRE_TOOL", hook);
        crate::env::set_var("HORON_AGENT_HOOK_PRE_TOOL_TIMEOUT_MS", timeout_ms.to_string());
        reset
    }

    #[tokio::test]
    async fn a_hook_that_writes_while_it_reads_never_reads_or_leaves_a_helper_is_heard() {
        let input = "x".repeat(1024 * 1024);
        for (script, answer) in [
            ("cat", input.as_str()),
            ("echo unread", "unread\n"),
            // A helper left running holds the pipes long after the answer.
            ("sleep 2 & echo answered", "answered\n"),
        ] {
            let child = tokio::process::Command::new("sh")
                .args(["-c", script])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .expect("spawn the hook");
            let output = tokio::time::timeout(std::time::Duration::from_secs(20), exchange(child, input.as_bytes()))
                .await
                .expect("neither side waits for the other")
                .expect("the hook's output");
            assert!(
                output.stdout == answer.as_bytes(),
                "{script}: {} bytes",
                output.stdout.len()
            );
        }
    }

    #[tokio::test]
    async fn pre_tool_gate_allows_on_exit_zero_and_blocks_on_exit_two() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::TempDir::new().expect("temp dir");

        // Blocking hook: reads stdin, writes a reason to stderr, exits 2.
        let block = write_executable_script(
            temp.path(),
            "block.sh",
            "#!/bin/sh\ncat > /dev/null\necho \"dangerous tool: $HORON_AGENT_HOOK_TOOL_NAME\" >&2\nexit 2\n",
        );
        {
            let _env = gate_test_config(&block.to_string_lossy(), 5000);
            let decision = run_pre_tool_gate("ses_g", None, "bash", r#"{"command":"rm -rf /"}"#).await;
            assert_eq!(
                decision,
                GateDecision::Block {
                    reason: "dangerous tool: bash".to_string()
                }
            );
        }

        // Allowing hook: exit 0.
        let allow = write_executable_script(temp.path(), "allow.sh", "#!/bin/sh\nexit 0\n");
        {
            let _env = gate_test_config(&allow.to_string_lossy(), 5000);
            let decision = run_pre_tool_gate("ses_g", None, "read", "{}").await;
            assert_eq!(decision, GateDecision::Allow);
        }
    }

    #[tokio::test]
    async fn pre_tool_gate_blocks_when_hook_leaves_helper_under_tight_timeout() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::TempDir::new().expect("temp dir");

        let block_with_helper = write_executable_script(
            temp.path(),
            "block_helper.sh",
            "#!/bin/sh\nsleep 2 &\necho \"blocked with helper\" >&2\nexit 2\n",
        );
        // Tighter than any fixed 250ms post-exit sleep: once the hook exits 2
        // within timeout, its block verdict must not fail open.
        let _env = gate_test_config(&block_with_helper.to_string_lossy(), 150);
        let decision = run_pre_tool_gate("ses_h", None, "bash", "{}").await;
        assert_eq!(
            decision,
            GateDecision::Block {
                reason: "blocked with helper".to_string()
            }
        );
    }
}
