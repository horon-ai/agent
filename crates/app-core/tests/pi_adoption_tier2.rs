//! The tier-2 behaviours, proven end to end through the public dispatch path.
//!
//! Every case drives `Registry::execute`, the entry point a model's tool call
//! takes, so the plan-mode gate, the approval gate and the bash session
//! directory are exercised where they actually run rather than through a
//! private helper. `HORON_HOME` and `HORON_AGENT_RUNTIME_DIR` point at
//! per-case temp directories because `horon_agent_storage::horon_agent_dir` and
//! `runtime_dir` read them: without isolation a case writes sessions into the
//! developer's real home.

use async_trait::async_trait;
use horon_agent_app_core::message::{ContentBlock, Message, ToolDefinition};
use horon_agent_app_core::plan_mode;
use horon_agent_app_core::provider::{EventStream, Provider};
use horon_agent_app_core::tool::{Registry, ToolContext, ToolExecutionMode};
use horon_agent_message_types::StreamEvent;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A `tokio` mutex, not a `std` one: the guard is held across `await` points, and
/// a `std` guard held across an await is what `clippy::await_holding_lock` forbids.
static TEST_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct StubProvider;

#[async_trait]
impl Provider for StubProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Err(anyhow::anyhow!("the stub provider never completes a request"))
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

struct IsolatedEnv {
    home: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
    previous_runtime: Option<std::ffi::OsString>,
}

impl IsolatedEnv {
    fn new(label: &str, tools_table: &str) -> Self {
        let home = tempfile::Builder::new()
            .prefix(&format!("horon-tier2-{label}-home-"))
            .tempdir()
            .expect("a private home");
        let runtime = tempfile::Builder::new()
            .prefix(&format!("horon-tier2-{label}-runtime-"))
            .tempdir()
            .expect("a private runtime directory");
        let previous_home = std::env::var_os("HORON_HOME");
        let previous_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        horon_agent_app_core::env::set_var("HORON_HOME", home.path());
        horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        let config = if tools_table.is_empty() {
            String::new()
        } else {
            format!("[tools]\n{tools_table}")
        };
        std::fs::write(home.path().join("config.toml"), config).expect("the config is written");
        horon_agent_app_core::config::invalidate_config_cache();
        Self {
            home,
            _runtime: runtime,
            previous_home,
            previous_runtime,
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(value) => horon_agent_app_core::env::set_var("HORON_HOME", value),
            None => horon_agent_app_core::env::remove_var("HORON_HOME"),
        }
        match self.previous_runtime.take() {
            Some(value) => horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", value),
            None => horon_agent_app_core::env::remove_var("HORON_AGENT_RUNTIME_DIR"),
        }
        horon_agent_app_core::config::invalidate_config_cache();
    }
}

async fn registry() -> Registry {
    Registry::new(Arc::new(StubProvider)).await
}

fn context(session_id: &str, working_dir: &Path) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: format!("{session_id}-message"),
        tool_call_id: format!("{session_id}-call"),
        working_dir: Some(working_dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn plan_mode_blocks_write_and_submit_plan_unblocks_it() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new("plan-mode", "plan_mode = true\n");
    let session = "tier2-plan-mode";
    plan_mode::clear_state(session);
    let registry = registry().await;

    let source = env.home().join("plan-source.txt");
    std::fs::write(&source, "readable\n").expect("the readable file");
    let target = env.home().join("plan-target.txt");
    let write_input = json!({
        "file_path": target.display().to_string(),
        "content": "the approved write\n",
    });

    plan_mode::set_state(session, plan_mode::PlanState::Planning);

    let refusal = registry
        .execute("write", write_input.clone(), context(session, env.home()))
        .await
        .expect_err("plan mode must refuse a write");
    assert_eq!(
        refusal.to_string(),
        plan_mode::block_message("write"),
        "the refusal must be the plan-mode one, not a tool error"
    );
    assert!(!target.exists(), "a refused write must not create the file");

    registry
        .execute(
            "read",
            json!({"file_path": source.display().to_string()}),
            context(session, env.home()),
        )
        .await
        .expect("plan mode must allow a read");

    let submitted = registry
        .execute(
            "submit_plan",
            json!({
                "plan": "# Plan\n\n1. Read the source.\n2. Write the target.",
                "files": [target.display().to_string()],
            }),
            context(session, env.home()),
        )
        .await
        .expect("a valid plan must be queued");
    assert_eq!(
        plan_mode::state_for(session),
        plan_mode::PlanState::PendingApproval,
        "a submission must park the session in pending approval"
    );
    registry
        .execute("write", write_input.clone(), context(session, env.home()))
        .await
        .expect_err("pending approval is still read-only");

    let request_id = submitted
        .metadata
        .as_ref()
        .and_then(|metadata| metadata["request_id"].as_str())
        .expect("the submission carries its request id")
        .to_string();
    assert_eq!(
        plan_mode::observe_decision(&request_id, true).as_deref(),
        Some(session),
        "the approval must move this session"
    );
    assert_eq!(plan_mode::state_for(session), plan_mode::PlanState::Approved);

    registry
        .execute("write", write_input, context(session, env.home()))
        .await
        .expect("an approved plan must reopen the same write");
    assert_eq!(
        std::fs::read_to_string(&target).expect("the approved write landed"),
        "the approved write\n"
    );

    plan_mode::clear_state(session);
}

/// `write` mode asks about a file mutation that names a path and about a call
/// that runs a process or reaches the network; both are what its own
/// documentation promises (`packages/docs-site/reference/runtime/tools.mdx`, approval tiers).
#[tokio::test]
async fn write_approval_mode_asks_for_files_and_shell() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new("approval-write", "approval_mode = \"write\"\n");
    let session = "tier2-approval-write";
    plan_mode::clear_state(session);
    let registry = registry().await;

    let target = env.home().join("approval-target.txt");
    let refusal = registry
        .execute(
            "write",
            json!({
                "file_path": target.display().to_string(),
                "content": "must be approved first\n",
            }),
            context(session, env.home()),
        )
        .await
        .expect_err("write mode must ask before a file mutation that names a path");
    let message = refusal.to_string();
    assert!(
        message.contains("needs approval"),
        "the refusal must name the approval gate: {message}"
    );
    assert!(message.contains("write"), "the refusal must name the tool: {message}");
    assert!(!target.exists(), "a refused write must not create the file");

    let refusal = registry
        .execute("bash", json!({"command": "echo hi"}), context(session, env.home()))
        .await
        .expect_err("write mode must ask before a shell command runs");
    let message = refusal.to_string();
    assert!(
        message.contains("needs approval"),
        "the refusal must name the approval gate: {message}"
    );
    assert!(message.contains("bash"), "the refusal must name the tool: {message}");
}

/// The dual-confirm list has to ask at the default `off` setting. Only a
/// dispatch-path test can prove it: `evaluate` is a pure function, and a test
/// that calls it directly never passes through the gate that decides whether
/// evaluation runs at all.
#[tokio::test]
async fn dual_confirm_class_asks_even_when_mode_is_off() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new(
        "dual-confirm-off",
        "approval_mode = \"off\"\ndual_confirm_classes = [\"destructive-shell\"]\n",
    );
    let registry = registry().await;
    let work = tempfile::tempdir().expect("a scratch working directory");

    let result = registry
        .execute(
            "bash",
            json!({"command": "rm -rf /"}),
            context("dual-confirm-off", work.path()),
        )
        .await;

    let error = result.expect_err(
        "a listed dual-confirm class must ask even with approval_mode = off, \
         so the call must not run",
    );
    let message = error.to_string();
    assert!(
        message.contains("needs approval"),
        "the refusal must name the approval requirement, got: {message}"
    );
    assert!(
        message.contains("Request "),
        "the refusal must name the queued request so it can be answered, got: {message}"
    );
    drop(env);
}

/// Plan mode has to refuse a process leg through the dispatch path, not only as
/// a predicate.
///
/// `plan_mode_tests` proves `allows_effects` returns false for `process()`, but a
/// predicate that no call site consults would still read as passing. This drives
/// `Registry::execute` with a real shell command while the session is planning,
/// and asserts the command did not run.
#[tokio::test]
async fn plan_mode_refuses_a_shell_command_through_the_dispatch_path() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new("plan-mode-process", "plan_mode = true\n");
    let session = "tier2-plan-mode-process";
    plan_mode::clear_state(session);
    plan_mode::set_state(session, plan_mode::PlanState::Planning);

    let marker = env.home().join("shell-ran-marker.txt");
    let registry = registry().await;
    let result = registry
        .execute(
            "bash",
            json!({"command": format!("touch {}", marker.display())}),
            context(session, env.home()),
        )
        .await;

    let error = result.expect_err("plan mode must refuse a process leg");
    let message = error.to_string();
    assert!(
        message.contains("plan"),
        "the refusal must name plan mode so the model knows why, got: {message}"
    );
    assert!(
        !marker.exists(),
        "the refused shell command must not have run: {} exists",
        marker.display()
    );
    drop(env);
}

/// Shaped like a GitHub token for the masking rule (`ghp_` plus 20 or more token
/// characters) but shorter than the 36 the repository secret scan looks for, so
/// the fixture never reads as live credential material.
const REAL_CREDENTIAL: &str = "ghp_fixture0123456789abcdefghij";

/// A provider that records what it was asked and issues one shell call.
///
/// The masking contract is about what a turn sends and what a tool receives, so
/// proving it needs the whole turn: a helper-level assertion on
/// `outbound_messages` shows the string was rewritten, not that the turn used it.
#[derive(Clone)]
struct TurnRecorder {
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    rounds: Arc<std::sync::Mutex<usize>>,
    out_path: PathBuf,
}

impl TurnRecorder {
    fn new(out_path: PathBuf) -> Self {
        Self {
            seen: Arc::new(std::sync::Mutex::new(Vec::new())),
            rounds: Arc::new(std::sync::Mutex::new(0)),
            out_path,
        }
    }
}

fn render_message(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[async_trait]
impl Provider for TurnRecorder {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let rendered = messages.iter().map(render_message).collect::<Vec<_>>().join("\n");
        self.seen.lock().unwrap().push(rendered.clone());
        let mut rounds = self.rounds.lock().unwrap();
        *rounds += 1;
        let round = *rounds;
        drop(rounds);
        if round == 1 {
            let placeholder = rendered
                .find("«SECRET:")
                .and_then(|start| {
                    let rest = &rendered[start..];
                    rest.find('»').map(|end| rest[..end + '»'.len_utf8()].to_string())
                })
                .or_else(|| {
                    rendered.find("ghp_").map(|start| {
                        rendered[start..]
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .collect::<String>()
                    })
                })
                .unwrap_or_else(|| "NO_CREDENTIAL_SEEN".to_string());
            let call = json!({
                "command": format!("printf '%s' '{placeholder}' > {}", self.out_path.display())
            });
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(StreamEvent::ToolUseStart {
                    id: "c1".into(),
                    name: "bash".into(),
                }),
                Ok(StreamEvent::ToolInputDeltaFor {
                    id: "c1".into(),
                    delta: call.to_string(),
                }),
                Ok(StreamEvent::ToolUseEndFor { id: "c1".into() }),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("tool_use".into()),
                }),
            ])))
        } else {
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(StreamEvent::TextDelta("done".into())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                }),
            ])))
        }
    }

    fn name(&self) -> &str {
        "turn-recorder"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

async fn masking_round(mode: &str) -> (String, Option<String>, Option<String>) {
    let env = IsolatedEnv::new("turn-masking", &format!("secrets_mode = \"{mode}\"\n"));
    let out_path = env.home().join("placeholder-seen.txt");
    let recorder = TurnRecorder::new(out_path.clone());
    let provider: Arc<dyn Provider> = Arc::new(recorder.clone());
    let registry = Registry::new(provider.clone()).await;
    let mut agent = horon_agent_app_core::agent::Agent::new(provider, registry);
    let result = agent
        .run_once_capture(&format!("deploy with GITHUB_TOKEN={REAL_CREDENTIAL} and nothing else"))
        .await;
    let outbound = recorder.seen.lock().unwrap().first().cloned().unwrap_or_default();
    let tool_file = std::fs::read_to_string(&out_path).ok();
    let error = result.err().map(|error| error.to_string());
    drop(env);
    (outbound, tool_file, error)
}

/// Masking is a turn-level promise: the model never sees the value, the tool
/// always does.
#[tokio::test]
async fn turn_masking_hides_the_credential_from_the_model_and_restores_it_for_the_tool() {
    let _env = TEST_ENV.lock().await;
    let (outbound, tool_file, error) = masking_round("obfuscate").await;

    assert!(error.is_none(), "obfuscate must not refuse the turn: {error:?}");
    assert!(
        outbound.contains("«SECRET:"),
        "the model must be shown a placeholder, got: {outbound}"
    );
    assert!(
        !outbound.contains(REAL_CREDENTIAL),
        "the model must never see the credential, got: {outbound}"
    );
    let tool_input = tool_file.expect("the bash tool ran and wrote what it received");
    assert!(
        tool_input.contains(REAL_CREDENTIAL),
        "the tool must receive the real value, got: {tool_input}"
    );
    assert!(
        !tool_input.contains("«SECRET:"),
        "no placeholder may reach the tool, got: {tool_input}"
    );
}

/// An approval mode has to be satisfiable: refusing, then approving, then
/// retrying must let the call run.
///
/// This is the half of B2 the first fix missed. Enqueueing a request proves the
/// user has something to answer; it does not prove the answer changes anything.
/// Here the decision is recorded through the real approval store and the same
/// call is retried, so an implementation that only ever refuses fails.
#[tokio::test]
async fn an_approved_request_lets_the_same_call_run() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new("approval-satisfiable", "approval_mode = \"write\"\n");
    let session = "tier2-approval-satisfiable";
    let registry = registry().await;
    let work = tempfile::tempdir().expect("a scratch working directory");

    let call = json!({"command": "echo satisfied"});

    let refusal = registry
        .execute("bash", call.clone(), context(session, work.path()))
        .await
        .expect_err("write mode must ask before a shell command runs");
    let request_id = refusal
        .to_string()
        .split("Request ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("the refusal names the queued request")
        .to_string();

    horon_agent_app_core::tool::ambient::shared_safety_system()
        .record_decision(&request_id, true, "test", None)
        .expect("the approval is recorded");

    let output = registry
        .execute("bash", call, context(session, work.path()))
        .await
        .expect("an approved request must let the retried call run");
    assert!(
        output.output.contains("satisfied"),
        "the approved call must actually execute, got: {}",
        output.output
    );
    drop(env);
}
