#![cfg_attr(test, allow(clippy::await_holding_lock))]
use super::*;
use crate::bus::BackgroundTaskStatus;
use crate::tool::StdinInputRequest;
use crate::tool::bash::BashTool;
use serde_json::json;
use tokio::process::Command as TokioCommand;
use tokio::sync::mpsc;

fn make_ctx(stdin_tx: Option<mpsc::UnboundedSender<StdinInputRequest>>) -> ToolContext {
    ToolContext {
        session_id: "test-session".to_string(),
        message_id: "test-msg".to_string(),
        tool_call_id: "test-call".to_string(),
        working_dir: Some(std::path::PathBuf::from("/tmp")),
        stdin_request_tx: stdin_tx,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

/// An unattended turn in a serving daemon, the only process whose bash
/// commands take the detached reload-persistable path.
fn make_agent_ctx(signal: horon_agent_agent_runtime::InterruptSignal) -> ToolContext {
    crate::server::reload::mark_process_reloads_in_place();
    ToolContext {
        tool_call_id: "test-call-agent".to_string(),
        graceful_shutdown_signal: Some(signal),
        execution_mode: crate::tool::ToolExecutionMode::AgentTurn,
        ..make_ctx(None)
    }
}

#[tokio::test]
async fn test_stdin_forwarding_single_line() {
    let (tx, mut rx) = mpsc::unbounded_channel::<StdinInputRequest>();
    let tool = BashTool::new();

    // "head -n1" reads one line from stdin and prints it
    let input = json!({"command": "head -n1", "timeout": 10000});
    let ctx = make_ctx(Some(tx));

    // Spawn the tool execution
    let tool_handle = tokio::spawn(async move { tool.execute(input, ctx).await });

    // Wait for the stdin request to arrive
    let req = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for stdin request")
        .expect("channel closed");

    assert!(req.request_id.starts_with("stdin-test-call-"));
    assert!(!req.is_password);

    // Send the response
    req.response_tx.send("test_input_line".to_string()).unwrap();

    // Wait for tool to finish
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), tool_handle)
        .await
        .expect("tool timed out")
        .expect("tool panicked")
        .expect("tool errored");

    assert!(
        result.output.contains("test_input_line"),
        "output should contain the input we sent: {}",
        result.output
    );
}

/// A byte that is not UTF-8 neither ends the capture nor the command, and a
/// shell that a signal killed is not reported as a success.
#[tokio::test]
async fn undecodable_output_is_kept_and_a_killed_shell_is_named() {
    let input = json!({"command": "printf 'one\\307\\321\\n'; echo two; kill -9 $$", "timeout": 10000});
    let result = BashTool::new()
        .execute(input, make_ctx(None))
        .await
        .expect("the call returns");
    for expected in ["one\u{FFFD}", "two", "Signal: SIGKILL"] {
        assert!(
            result.output.contains(expected),
            "missing {expected}: {}",
            result.output
        );
    }
}

/// The status a background task ends with. The deadline is far beyond what the
/// commands here need: how soon an end is seen depends on the machine's load
/// (#593), and a task that never ends still fails.
async fn finished(task_id: &str) -> crate::background::TaskStatusFile {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let status = crate::background::global()
            .status(task_id)
            .await
            .expect("status should exist");
        if status.status != BackgroundTaskStatus::Running {
            return status;
        }
        assert!(std::time::Instant::now() < deadline, "the task never ended");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn test_foreground_timeout_promotes_and_command_keeps_running() {
    let tool = BashTool::new();
    // No stdin channel and Direct mode -> plain foreground path. The command runs
    // longer than the timeout, so it should be promoted to background and keep
    // running to completion rather than being killed at the timeout.
    let input = json!({"command": "sleep 2; echo fg_promote_ok", "timeout": 1000});
    let ctx = make_ctx(None);

    let result = tool
        .execute(input, ctx)
        .await
        .expect("timeout should promote the still-running command to background");
    assert!(
        result.output.contains("continuing in background"),
        "output should explain background promotion: {}",
        result.output
    );
    let metadata = result.metadata.expect("expected background metadata");
    assert_eq!(metadata["background"], true);
    assert_eq!(metadata["timeout_promoted"], true);
    let task_id = metadata["task_id"]
        .as_str()
        .expect("task_id should be present")
        .to_string();

    // Promotion must retain an output artifact before returning, even though
    // this in-process path only fills it once the command finishes.
    assert!(
        crate::background::global().output(&task_id).await.is_some(),
        "output artifact should exist immediately after promotion"
    );

    // The promoted command finishes on its own.
    let status = finished(&task_id).await;
    assert_eq!(status.status, BackgroundTaskStatus::Completed);

    let output = crate::background::global()
        .output(&task_id)
        .await
        .expect("output should exist");
    assert!(
        output.contains("fg_promote_ok"),
        "command should have continued after foreground timeout: {output}"
    );
}

#[tokio::test]
async fn a_command_returns_when_its_shell_ends_and_its_helper_goes_on() {
    if !horon_agent_platform::term::shell_is_posix() || !horon_agent_platform::process::process_groups_supported() {
        return;
    }
    let input = json!({"command": "sleep 60 & echo ready; exit 3"});
    let result = BashTool::new().execute(input, make_ctx(None)).await.expect("ran");
    assert!(result.output.starts_with("ready"), "{}", result.output);
    assert!(result.output.contains("Exit code: 3"), "{}", result.output);
    let metadata = result.metadata.expect("metadata");
    assert_eq!(metadata["exit_status"]["exit_code"], 3);
    let task_id = metadata["task_id"].as_str().expect("the helper is a task").to_string();
    assert!(result.output.contains(&task_id), "{}", result.output);
    crate::background::global().cancel(&task_id).await.expect("cancelled");
    assert_ne!(finished(&task_id).await.status, BackgroundTaskStatus::Running);
}

#[tokio::test]
async fn a_short_timeout_preserves_exit_code_when_shell_ends_before_deadline_with_helper() {
    if !horon_agent_platform::term::shell_is_posix() || !horon_agent_platform::process::process_groups_supported() {
        return;
    }
    // Shell exits at ~500ms while the 1000ms deadline fires before the 1s
    // post-exit HELPER_GRACE would expire, exercising deadline-after-exit.
    let input = json!({"command": "sleep 0.5; sleep 60 & echo fail; exit 3", "timeout": 1000});
    let result = BashTool::new().execute(input, make_ctx(None)).await.expect("ran");
    assert!(result.output.starts_with("fail"), "{}", result.output);
    assert!(result.output.contains("Exit code: 3"), "{}", result.output);
    let metadata = result.metadata.expect("metadata");
    assert_eq!(metadata["exit_status"]["exit_code"], 3);
    assert_ne!(metadata["timeout_promoted"], true);
    let task_id = metadata["task_id"].as_str().expect("the helper is a task").to_string();
    crate::background::global().cancel(&task_id).await.expect("cancelled");
    assert_ne!(finished(&task_id).await.status, BackgroundTaskStatus::Running);
}

#[tokio::test]
async fn a_short_lived_helper_finishes_without_background_promotion() {
    if !horon_agent_platform::term::shell_is_posix() || !horon_agent_platform::process::process_groups_supported() {
        return;
    }
    let input = json!({"command": "sleep 0.1 & echo quick", "timeout": 10000});
    let result = BashTool::new().execute(input, make_ctx(None)).await.expect("ran");
    assert!(result.output.contains("quick"), "{}", result.output);
    let metadata = result.metadata.unwrap_or_default();
    assert_ne!(metadata["background"], true, "unexpected promotion: {metadata}");
}

#[test]
fn a_timeout_under_a_second_is_read_as_seconds() {
    let used = |asked| {
        let timeout = resolve_bash_timeout(asked);
        (timeout.duration.map(|duration| duration.as_secs()), timeout.note())
    };
    assert_eq!(used(None), (Some(120), String::new()));
    assert_eq!(used(Some(0)), (None, String::new()));
    assert_eq!(used(Some(5000)), (Some(5), String::new()));
    let (seconds, note) = used(Some(60));
    assert_eq!(seconds, Some(60));
    assert!(note.contains("60 was read as seconds: 60000ms"), "{note}");
    let (clamped_secs, clamped_note) = used(Some(900));
    assert_eq!(clamped_secs, Some(600));
    assert!(
        clamped_note.contains("900 was read as seconds and clamped to 600000ms"),
        "{clamped_note}"
    );
    assert!(used(Some(700_000)).1.contains("clamped to 600000ms"));
}

/// A server that a terminal client started shares that terminal, so a command
/// that got the server's input would take the keys the user types.
#[tokio::test]
async fn a_command_does_not_get_the_input_of_this_process() {
    if !std::path::Path::new("/proc/self/fd").exists() {
        return;
    }
    let input = json!({"command": "readlink /proc/self/fd/0", "timeout": 10000});
    let result = BashTool::new().execute(input, make_ctx(None)).await.expect("ran");
    assert_eq!(result.output.trim(), "/dev/null");
}

#[tokio::test]
async fn test_reload_persistable_bash_continues_in_background() {
    let tool = BashTool::new();
    let signal = horon_agent_agent_runtime::InterruptSignal::new();
    let ctx = make_agent_ctx(signal.clone());

    let signal_task = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        signal.fire();
    });

    let result = crate::server::IN_A_RELOAD
        .scope(
            true,
            tool.execute(
                json!({"command": "sleep 1; echo reload_persist_ok", "timeout": 10000}),
                ctx,
            ),
        )
        .await
        .expect("reload-persistable command should succeed");
    signal_task.await.expect("signal task should complete");

    let metadata = result.metadata.expect("expected background metadata");
    assert_eq!(metadata["background"], true);
    assert_eq!(metadata["reload_persisted"], true);
    let task_id = metadata["task_id"]
        .as_str()
        .expect("task_id should be present")
        .to_string();
    let output_file =
        std::path::PathBuf::from(metadata["output_file"].as_str().expect("output_file should be present"));
    let status_file =
        std::path::PathBuf::from(metadata["status_file"].as_str().expect("status_file should be present"));

    let status = finished(&task_id).await;
    assert_eq!(status.status, BackgroundTaskStatus::Completed);
    let output = crate::background::global()
        .output(&task_id)
        .await
        .expect("output should exist");
    assert!(output.contains("reload_persist_ok"), "output was: {output}");

    let _ = tokio::fs::remove_file(output_file).await;
    let _ = tokio::fs::remove_file(status_file).await;
}

#[tokio::test]
async fn test_background_command_respects_timeout() {
    let tool = BashTool::new();
    let ctx = make_ctx(None);

    let result = tool
        .execute(
            json!({
                "command": "sleep 5; echo should_not_print",
                "run_in_background": true,
                "timeout": 1000,
                "notify": false,
                "wake": false,
            }),
            ctx,
        )
        .await
        .expect("background command should start");

    let metadata = result.metadata.expect("expected metadata");
    let task_id = metadata["task_id"]
        .as_str()
        .expect("task id should be present")
        .to_string();

    let status = finished(&task_id).await;
    assert_eq!(status.status, BackgroundTaskStatus::Failed);
    assert_eq!(status.exit_code, Some(124));
    assert!(
        status.error.as_deref().unwrap_or_default().contains("timed out"),
        "timeout failure should be recorded: {status:?}"
    );

    let output = crate::background::global()
        .output(&task_id)
        .await
        .expect("output should exist");
    assert!(output.contains("timed out after 1000ms"), "output was: {output}");
    assert!(
        !output.contains("should_not_print"),
        "timed-out command should not complete normally: {output}"
    );
}

// Destructive-command gate integration (#604).
//
// The unit-level policy is covered in horon-agent-command-risk. These tests pin the
// wiring: that the gate actually sits in the bash tool's execute path, that it
// refuses before spawning a process, and that it does not disturb normal work.

/// Each gate test passes its own session id. The bash tool remembers the
/// directory a session's last call ended in and starts the next call there, so
/// a session id shared across these parallel tests let one test start in
/// another test's temp dir after that test had deleted it (ENOENT on spawn), or
/// run its commands in the wrong directory.
fn gate_ctx(session_id: &str, working_dir: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "m".to_string(),
        tool_call_id: "c".to_string(),
        working_dir: Some(std::path::PathBuf::from(working_dir)),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn bash_refuses_to_delete_the_home_directory() {
    // The #604 incident, at the real tool boundary.
    //
    // The gate resolves HOME from the process environment, so both this test
    // and `indirect_dispatch_paths_cannot_bypass_the_gate` mutate a global that
    // the other can observe mid-run. Serialize them on the shared env lock, the
    // same way the other env-sensitive tool tests do.
    let _env_guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("temp home");
    let home = temp.path().to_string_lossy().to_string();
    let previous = std::env::var("HOME").ok();
    // SAFETY: single-threaded test setup; restored below.
    unsafe { std::env::set_var("HOME", &home) };

    let canary = temp.path().join("precious.txt");
    std::fs::write(&canary, "user data").expect("write canary");

    let result = BashTool::new()
        .execute(
            serde_json::json!({ "command": format!("rm -rf {home}") }),
            gate_ctx("gate-test-home", "/tmp"),
        )
        .await;

    match previous {
        Some(value) => unsafe { std::env::set_var("HOME", value) },
        None => unsafe { std::env::remove_var("HOME") },
    }

    let error = result.expect_err("deleting HOME must be refused");
    assert!(
        error.to_string().contains("blocked"),
        "expected an outright block, got: {error}"
    );
    assert!(
        canary.exists(),
        "the gate must refuse before the process runs; the file was deleted"
    );
}

#[tokio::test]
async fn bash_holds_a_risky_delete_until_justified_then_runs_it() {
    let temp = tempfile::tempdir().expect("temp dir");
    let workdir = temp.path().join("work");
    let target = temp.path().join("outside");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::create_dir_all(&target).expect("target");
    std::fs::write(target.join("f.txt"), "x").expect("file");

    // What is deleted stands in a file, so the command alone does not tell. A
    // path written out would be judged by where the system keeps temporary files.
    std::fs::write(workdir.join("list"), target.to_string_lossy().as_bytes()).expect("list");
    let command = "rm -rf \"$(cat list)\"";
    let tool = BashTool::new();

    // First attempt: no justification, so it is held.
    let held = tool
        .execute(
            serde_json::json!({ "command": command }),
            gate_ctx("gate-test-risky-delete", workdir.to_str().expect("utf8")),
        )
        .await
        .expect_err("first attempt should be held");
    assert!(held.to_string().contains("justification"), "{held}");
    assert!(target.exists(), "nothing should have been deleted yet");

    // A blind retry is held identically: repetition is not consent.
    let retried = tool
        .execute(
            serde_json::json!({ "command": command }),
            gate_ctx("gate-test-risky-delete", workdir.to_str().expect("utf8")),
        )
        .await
        .expect_err("a blind retry should still be held");
    assert!(retried.to_string().contains("justification"));
    assert!(target.exists());

    // With a real justification it proceeds.
    tool.execute(
        serde_json::json!({
            "command": command,
            "justification": "The user asked me to remove the outside/ fixture \
                              directory they created earlier in this session.",
        }),
        gate_ctx("gate-test-risky-delete", workdir.to_str().expect("utf8")),
    )
    .await
    .expect("a justified command should run");
    assert!(!target.exists(), "the justified delete should have run");
}

#[tokio::test]
async fn indirect_dispatch_paths_cannot_bypass_the_gate() {
    // batch, and every other caller, dispatch through Tool::execute rather than
    // reimplementing it, so the gate lives at the only chokepoint. Assert that
    // directly: calling execute for a background job (the one path that returns
    // early) is still gated.
    let _env_guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("temp home");
    let home = temp.path().to_string_lossy().to_string();
    let previous = std::env::var("HOME").ok();
    // SAFETY: single-threaded test setup; restored below.
    unsafe { std::env::set_var("HOME", &home) };
    let canary = temp.path().join("precious.txt");
    std::fs::write(&canary, "user data").expect("canary");

    let result = BashTool::new()
        .execute(
            serde_json::json!({
                "command": format!("rm -rf {home}"),
                "run_in_background": true,
            }),
            gate_ctx("gate-test-indirect", "/tmp"),
        )
        .await;

    match previous {
        Some(value) => unsafe { std::env::set_var("HOME", value) },
        None => unsafe { std::env::remove_var("HOME") },
    }

    assert!(
        result.is_err(),
        "background dispatch must be gated too, not just foreground"
    );
    assert!(canary.exists(), "the file must survive a backgrounded call");
}

// Session working directory between calls ([tools] bash_session_cwd).
//
// The switch and the per-session map are process-wide, so these tests take one
// shared lock and each owns its session id and its own temp tree.

/// ACP terminal delegation: the daemon hands a foreground call to the editor's
/// terminal instead of spawning it, and every created terminal is released.
mod bash_client_terminal {
    use super::*;
    use crate::protocol::{AcpClientCapabilities, ClientRpcError, ServerEvent};
    use crate::tool::{acp_session, client_bridge};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex as StdMutex};

    const CONNECTION: &str = "conn-terminal";

    fn terminal_caps() -> AcpClientCapabilities {
        AcpClientCapabilities {
            terminal: true,
            ..AcpClientCapabilities::default()
        }
    }

    #[derive(Clone, Default)]
    struct Behaviour {
        fail_create: bool,
        cancel_create: bool,
        never_exit: bool,
        cancel_wait: bool,
        kill_gate: Option<Arc<tokio::sync::Notify>>,
    }

    fn terminal_ctx(session: &str, working_dir: &Path) -> ToolContext {
        ToolContext {
            session_id: session.to_string(),
            message_id: "terminal-message".to_string(),
            tool_call_id: "terminal-call".to_string(),
            working_dir: Some(working_dir.to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        }
    }

    /// `terminal_ctx` with the stdin channel a daemon connection always installs.
    fn daemon_ctx(session: &str) -> (ToolContext, mpsc::UnboundedReceiver<StdinInputRequest>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut ctx = terminal_ctx(session, Path::new("/tmp"));
        ctx.stdin_request_tx = Some(tx);
        (ctx, rx)
    }

    /// A real ACP session claiming its turn, plus a receiver for the client
    /// requests the daemon would have written to the editor.
    struct TerminalHarness {
        session: String,
        session_token: u64,
        bridge_token: u64,
        turn: Option<acp_session::TurnOwnership>,
        bridge: Arc<client_bridge::ClientBridge>,
        events: Option<mpsc::UnboundedReceiver<ServerEvent>>,
        methods: Arc<StdMutex<Vec<String>>>,
        params: Arc<StdMutex<Vec<(String, Value)>>>,
        recorded: Arc<tokio::sync::Notify>,
    }

    impl TerminalHarness {
        fn new(session: &str, caps: AcpClientCapabilities) -> Self {
            let (tx, events) = mpsc::unbounded_channel();
            let session_token = acp_session::install(session, CONNECTION, tx.clone());
            let bridge_token = client_bridge::install(session, CONNECTION, caps, tx);
            let turn = acp_session::claim_turn(session, Some(CONNECTION));
            assert!(turn.is_owning(), "the harness must own the session's turn");
            let bridge = client_bridge::for_session(session).expect("the owning turn sees the bridge");
            Self {
                session: session.to_string(),
                session_token,
                bridge_token,
                turn: Some(turn),
                bridge,
                events: Some(events),
                methods: Arc::new(StdMutex::new(Vec::new())),
                params: Arc::new(StdMutex::new(Vec::new())),
                recorded: Arc::new(tokio::sync::Notify::new()),
            }
        }

        fn start_fake_client(&mut self, behaviour: Behaviour) {
            let events = self.events.take().expect("the fake client starts once");
            spawn_fake_client(
                events,
                Arc::clone(&self.bridge),
                Arc::clone(&self.methods),
                Arc::clone(&self.params),
                Arc::clone(&self.recorded),
                behaviour,
            );
        }

        fn methods(&self) -> Vec<String> {
            self.methods.lock().unwrap().clone()
        }

        fn method_names(&self) -> String {
            self.methods().join(", ")
        }

        fn params_for(&self, method: &str) -> Vec<Value> {
            self.params
                .lock()
                .unwrap()
                .iter()
                .filter(|(name, _)| name == method)
                .map(|(_, params)| params.clone())
                .collect()
        }

        fn finish(mut self) {
            drop(self.turn.take());
            client_bridge::clear(&self.session, self.bridge_token);
            acp_session::clear(&self.session, self.session_token);
        }
    }

    fn unknown_terminal() -> ClientRpcError {
        ClientRpcError {
            code: -32000,
            message: "unknown terminal".to_string(),
        }
    }

    struct FakeTerminal {
        child: tokio::process::Child,
        stdout: Arc<StdMutex<String>>,
        stderr: Arc<StdMutex<String>>,
        readers: Vec<tokio::task::JoinHandle<()>>,
        exit: Option<Value>,
    }

    impl FakeTerminal {
        async fn spawn(params: &Value) -> Self {
            let mut command = TokioCommand::new(params["command"].as_str().unwrap_or("bash"));
            if let Some(args) = params["args"].as_array() {
                command.args(args.iter().filter_map(Value::as_str));
            }
            if let Some(cwd) = params["cwd"].as_str() {
                command.current_dir(cwd);
            }
            if let Some(env) = params["env"].as_array() {
                for variable in env {
                    if let (Some(name), Some(value)) = (variable["name"].as_str(), variable["value"].as_str()) {
                        command.env(name, value);
                    }
                }
            }
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let mut child = command.spawn().expect("the fake client's terminal must spawn");
            let mut stdout = child.stdout.take().expect("stdout");
            let mut stderr = child.stderr.take().expect("stderr");
            let out = Arc::new(StdMutex::new(String::new()));
            let err = Arc::new(StdMutex::new(String::new()));
            let out_sink = Arc::clone(&out);
            let err_sink = Arc::clone(&err);
            let readers = vec![
                tokio::spawn(async move {
                    let mut text = String::new();
                    let _ = stdout.read_to_string(&mut text).await;
                    out_sink.lock().unwrap().push_str(&text);
                }),
                tokio::spawn(async move {
                    let mut text = String::new();
                    let _ = stderr.read_to_string(&mut text).await;
                    err_sink.lock().unwrap().push_str(&text);
                }),
            ];
            Self {
                child,
                stdout: out,
                stderr: err,
                readers,
                exit: None,
            }
        }

        async fn wait(&mut self) -> Value {
            if self.exit.is_none() {
                let status = self.child.wait().await.expect("the fake terminal's child must exit");
                for reader in self.readers.drain(..) {
                    let _ = reader.await;
                }
                self.exit = Some(json!({"exitCode": status.code(), "signal": null}));
            }
            self.exit.clone().expect("the exit status is known after waiting")
        }

        fn kill(&mut self) {
            let _ = self.child.start_kill();
        }

        /// Compose the two streams the way the local path does: stdout, then
        /// stderr after a separating newline.
        fn output(&self) -> String {
            let stdout = self.stdout.lock().unwrap().clone();
            let stderr = self.stderr.lock().unwrap().clone();
            let mut output = stdout;
            if !stderr.is_empty() {
                if !output.is_empty() {
                    output.push('\n');
                }
                output.push_str(&stderr);
            }
            output
        }
    }

    fn spawn_fake_client(
        mut events: mpsc::UnboundedReceiver<ServerEvent>,
        bridge: Arc<client_bridge::ClientBridge>,
        methods: Arc<StdMutex<Vec<String>>>,
        params: Arc<StdMutex<Vec<(String, Value)>>>,
        recorded: Arc<tokio::sync::Notify>,
        behaviour: Behaviour,
    ) {
        tokio::spawn(async move {
            let mut terminals: HashMap<String, FakeTerminal> = HashMap::new();
            let mut sequence = 0u32;
            while let Some(event) = events.recv().await {
                let ServerEvent::ClientRequest {
                    request_id,
                    method,
                    params: request_params,
                    ..
                } = event
                else {
                    continue;
                };
                methods.lock().unwrap().push(method.clone());
                params.lock().unwrap().push((method.clone(), request_params.clone()));
                recorded.notify_waiters();
                let terminal_id = request_params["terminalId"].as_str().map(str::to_string);
                let answer = match method.as_str() {
                    "terminal/create" => {
                        if behaviour.fail_create || behaviour.cancel_create {
                            let (code, message) = if behaviour.cancel_create {
                                (-32800, "request cancelled")
                            } else {
                                (-32000, "terminals are disabled in this client")
                            };
                            let _ = bridge.complete(
                                &request_id,
                                Err(ClientRpcError {
                                    code,
                                    message: message.to_string(),
                                }),
                            );
                            continue;
                        }
                        sequence += 1;
                        let id = format!("terminal-{sequence}");
                        terminals.insert(id.clone(), FakeTerminal::spawn(&request_params).await);
                        Ok(json!({"terminalId": id}))
                    }
                    // A client that never exits leaves this request unanswered on
                    // purpose, which is what the tool's own deadline must bound.
                    "terminal/wait_for_exit" if behaviour.never_exit => continue,
                    "terminal/wait_for_exit" if behaviour.cancel_wait => Err(ClientRpcError {
                        code: -32800,
                        message: "request cancelled".to_string(),
                    }),
                    "terminal/wait_for_exit" => match terminal_id.as_deref().and_then(|id| terminals.get_mut(id)) {
                        Some(terminal) => Ok(terminal.wait().await),
                        None => Err(unknown_terminal()),
                    },
                    "terminal/output" => match terminal_id.as_deref().and_then(|id| terminals.get(id)) {
                        Some(terminal) => {
                            let mut answer = json!({
                                "output": terminal.output(),
                                "truncated": false,
                            });
                            if let Some(exit) = terminal.exit.clone() {
                                answer["exitStatus"] = exit;
                            }
                            Ok(answer)
                        }
                        None => Err(unknown_terminal()),
                    },
                    "terminal/kill" => {
                        if let Some(gate) = &behaviour.kill_gate {
                            gate.notified().await;
                        }
                        if let Some(terminal) = terminal_id.as_deref().and_then(|id| terminals.get_mut(id)) {
                            terminal.kill();
                        }
                        Ok(json!({}))
                    }
                    "terminal/release" => {
                        if let Some(id) = terminal_id.as_deref() {
                            terminals.remove(id);
                        }
                        Ok(json!({}))
                    }
                    other => Err(ClientRpcError {
                        code: -32601,
                        message: format!("{other} is not supported by this client"),
                    }),
                };
                let _ = bridge.complete(&request_id, answer);
            }
        });
    }

    #[tokio::test]
    async fn bash_uses_client_terminal_and_releases() {
        let session = "bash-client-terminal-happy";
        let tool = BashTool::new();
        let local = tool
            .execute(json!({"command": "echo hi"}), daemon_ctx(session).0)
            .await
            .expect("the local run formats the reference output");

        let mut harness = TerminalHarness::new(session, terminal_caps());
        harness.start_fake_client(Behaviour::default());
        let (ctx, mut stdin_rx) = daemon_ctx(session);
        let delegated = tool
            .execute(json!({"command": "echo hi"}), ctx)
            .await
            .expect("the delegated run returns the client terminal's output");

        assert_eq!(
            delegated.output, local.output,
            "a delegated run must be formatted exactly like a local one"
        );
        assert_eq!(
            harness.method_names(),
            "terminal/create, terminal/wait_for_exit, terminal/output, terminal/release"
        );
        let create = harness.params_for("terminal/create").remove(0);
        assert_eq!(create["command"], "bash");
        assert!(
            create["args"][1]
                .as_str()
                .expect("the command text is an argument")
                .contains("echo hi")
        );
        assert_eq!(create["outputByteLimit"], super::MAX_OUTPUT_BYTES);
        assert!(
            create["cwd"].as_str().expect("an absolute cwd").starts_with('/'),
            "the client terminal needs an absolute cwd: {create}"
        );
        assert!(
            stdin_rx.try_recv().is_err(),
            "delegation must not ask the daemon side for stdin"
        );
        harness.finish();
    }

    #[tokio::test]
    async fn cancelled_wait_kills_client_terminal_before_releasing() {
        let session = "bash-client-terminal-cancel-wait";
        let mut harness = TerminalHarness::new(session, terminal_caps());
        harness.start_fake_client(Behaviour {
            cancel_wait: true,
            ..Behaviour::default()
        });
        let (ctx, _stdin_rx) = daemon_ctx(session);
        let error = BashTool::new()
            .execute(json!({"command": "sleep 60"}), ctx)
            .await
            .expect_err("cancelled wait_for_exit must fail the bash call");
        assert!(error.to_string().contains("exit"), "{error:#}");
        assert_eq!(
            harness.method_names(),
            "terminal/create, terminal/wait_for_exit, terminal/kill, terminal/release"
        );
        harness.finish();
    }

    #[tokio::test]
    async fn dropped_client_terminal_call_kills_before_releasing() {
        let session = "bash-client-terminal-dropped";
        let mut harness = TerminalHarness::new(session, terminal_caps());
        harness.start_fake_client(Behaviour {
            never_exit: true,
            ..Behaviour::default()
        });
        let (ctx, _stdin_rx) = daemon_ctx(session);
        let call = tokio::spawn(async move { BashTool::new().execute(json!({"command": "sleep 60"}), ctx).await });

        let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !harness.methods().iter().any(|m| m == "terminal/wait_for_exit") {
            assert!(
                std::time::Instant::now() < wait_deadline,
                "terminal/wait_for_exit never sent: {:?}",
                harness.methods()
            );
            harness.recorded.notified().await;
        }
        call.abort();

        let release_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !harness.methods().iter().any(|m| m == "terminal/release") {
            assert!(
                std::time::Instant::now() < release_deadline,
                "terminal/release never sent after drop: {:?}",
                harness.methods()
            );
            drop(tokio::time::timeout(std::time::Duration::from_millis(50), harness.recorded.notified()).await);
        }
        assert_eq!(
            harness.method_names(),
            "terminal/create, terminal/wait_for_exit, terminal/kill, terminal/release"
        );
        harness.finish();
    }

    #[tokio::test]
    async fn timed_out_client_terminal_kills_once_before_output_and_release() {
        let session = "bash-client-terminal-timeout";
        let mut harness = TerminalHarness::new(session, terminal_caps());
        harness.start_fake_client(Behaviour {
            never_exit: true,
            ..Behaviour::default()
        });
        let (ctx, _stdin_rx) = daemon_ctx(session);
        let result = BashTool::new()
            .execute(json!({"command": "sleep 60", "timeout": 1000}), ctx)
            .await
            .expect("timeout reports output after kill");
        assert!(result.output.contains("timed out"), "{}", result.output);
        assert_eq!(
            harness.method_names(),
            "terminal/create, terminal/wait_for_exit, terminal/kill, terminal/output, terminal/release"
        );
        harness.finish();
    }

    #[tokio::test]
    async fn aborted_cleanup_after_cancelled_wait_still_releases_after_kill() {
        let session = "bash-client-terminal-abort-mid-cleanup";
        let kill_gate = Arc::new(tokio::sync::Notify::new());
        let mut harness = TerminalHarness::new(session, terminal_caps());
        harness.start_fake_client(Behaviour {
            cancel_wait: true,
            kill_gate: Some(Arc::clone(&kill_gate)),
            ..Behaviour::default()
        });
        let (ctx, _stdin_rx) = daemon_ctx(session);
        let call = tokio::spawn(async move { BashTool::new().execute(json!({"command": "sleep 60"}), ctx).await });

        // Wait until `finish()` has sent `terminal/kill` and is blocked on its reply.
        let kill_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !harness.methods().iter().any(|m| m == "terminal/kill") {
            assert!(
                std::time::Instant::now() < kill_deadline,
                "terminal/kill never sent: {:?}",
                harness.methods()
            );
            drop(tokio::time::timeout(std::time::Duration::from_millis(50), harness.recorded.notified()).await);
        }

        // Simulate `Request::Cancel` aborting the turn task mid-cleanup, before
        // `terminal/kill` replies. Cleanup must keep running and still send `terminal/release`.
        call.abort();
        let _ = call.await;
        kill_gate.notify_one();

        let release_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !harness.methods().iter().any(|m| m == "terminal/release") {
            assert!(
                std::time::Instant::now() < release_deadline,
                "terminal/release leaked after abort during kill: {:?}",
                harness.methods()
            );
            drop(tokio::time::timeout(std::time::Duration::from_millis(50), harness.recorded.notified()).await);
        }
        assert_eq!(
            harness.method_names(),
            "terminal/create, terminal/wait_for_exit, terminal/kill, terminal/release"
        );
        harness.finish();
    }

    #[tokio::test]
    async fn cancelled_create_does_not_fall_back_to_local_execution() {
        let session = "bash-client-terminal-cancel-create";
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("must_not_exist");
        let mut harness = TerminalHarness::new(session, terminal_caps());
        harness.start_fake_client(Behaviour {
            cancel_create: true,
            ..Behaviour::default()
        });
        let (ctx, _stdin_rx) = daemon_ctx(session);
        let err = BashTool::new()
            .execute(json!({"command": format!("touch '{}'", marker.display())}), ctx)
            .await
            .expect_err("cancelled terminal/create must fail instead of falling back locally");
        assert!(err.to_string().contains("cancelled"), "{err:#}");
        assert!(!marker.exists(), "cancelled bash command must not execute locally");
        assert_eq!(harness.method_names(), "terminal/create");
        harness.finish();
    }
}

#[cfg(unix)]
#[test]
fn long_bash_output_spills_to_a_readable_artifact() {
    // The artifact is written and read under `HORON_HOME`, which other tests move.
    let _env = crate::storage::lock_test_env();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let ctx = make_ctx(None);
        let result = BashTool::new()
            .execute(json!({"command": "seq 1 200000"}), ctx.clone())
            .await
            .expect("the long command should succeed");
        assert!(result.output.starts_with("1\n"), "the head survives");
        assert!(result.output.contains("200000"), "the tail survives");
        assert!(
            result.output.contains("omitted from `bash` output"),
            "the cut is marked: {}",
            result.output
        );
        let marker = result
            .output
            .rfind("artifact://")
            .expect("the full output is saved as an artifact");
        let id: String = result.output[marker + "artifact://".len()..]
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        assert!(!id.is_empty(), "the artifact pointer names an id: {}", result.output);

        let read = crate::tool::read::ReadTool::new()
            .execute(json!({ "file_path": format!("artifact://{id}:-3") }), ctx)
            .await
            .expect("the artifact should be readable");
        for expected in ["199998", "199999", "200000"] {
            assert!(read.output.contains(expected), "missing {expected}: {}", read.output);
        }
        assert!(
            !read.output.contains("199997"),
            "only the last three lines: {}",
            read.output
        );
    });
}

#[tokio::test]
async fn a_missing_session_directory_is_named_instead_of_the_command() {
    let missing = std::env::temp_dir().join(format!("horon-agent-gone-{}", std::process::id()));
    let ctx = gate_ctx("session_missing_dir", missing.to_str().unwrap());
    for background in [false, true] {
        let error = BashTool::new()
            .execute(
                json!({ "command": "true", "run_in_background": background }),
                ctx.clone(),
            )
            .await
            .expect_err("nothing can start there")
            .to_string();
        assert!(error.contains("working directory does not exist"), "{error}");
        assert!(error.contains(missing.to_str().unwrap()), "{error}");
    }
}

/// Start `tool` on a command that waits for a child, and answer the call with
/// the pid of that child.
async fn started(ctx: ToolContext) -> (std::pin::Pin<Box<dyn Future<Output = Result<ToolOutput>> + Send>>, u32) {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("pid");
    let input = json!({
        "command": format!("sleep 60 & echo $! > {0}.part && mv {0}.part {0}; wait", pid_file.display()),
    });
    let mut call: std::pin::Pin<Box<dyn Future<Output = Result<ToolOutput>> + Send>> =
        Box::pin(async move { BashTool::new().execute(input, ctx).await });
    loop {
        tokio::select! {
            ended = &mut call => panic!("the command ended by itself: {:?}", ended.map(|output| output.output)),
            () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
        }
        if let Ok(pid) = std::fs::read_to_string(&pid_file) {
            return (call, pid.trim().parse().expect("a pid"));
        }
    }
}

async fn assert_ends(pid: u32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while horon_agent_platform::is_process_running(pid) {
        assert!(std::time::Instant::now() < deadline, "the command still runs");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// A cancelled turn drops the call. The command must end with it, also in a
/// server, which lives on and has nothing that would list the command.
#[tokio::test]
async fn a_dropped_call_ends_its_command_in_a_server() {
    if !horon_agent_platform::process::process_groups_supported() {
        return;
    }
    crate::server::reload::mark_process_reloads_in_place();
    let (attended, attended_pid) = started(make_ctx(None)).await;
    let signal = horon_agent_agent_runtime::InterruptSignal::new();
    let (unattended, unattended_pid) = started(make_agent_ctx(signal)).await;
    crate::server::IN_A_RELOAD.sync_scope(false, || drop((attended, unattended)));
    assert_ends(attended_pid).await;
    assert_ends(unattended_pid).await;
}

#[tokio::test]
async fn a_cancelled_unattended_turn_does_not_leave_its_command_behind() {
    if !horon_agent_platform::process::process_groups_supported() {
        return;
    }
    let signal = horon_agent_agent_runtime::InterruptSignal::new();
    let (call, pid) = started(make_agent_ctx(signal.clone())).await;
    signal.fire();
    let error = match crate::server::IN_A_RELOAD.scope(false, call).await {
        Ok(output) => panic!("the call did not report the stop: {}", output.output),
        Err(error) => error,
    };
    assert!(error.to_string().contains("cancelled turn"), "{error}");
    assert_ends(pid).await;
}
