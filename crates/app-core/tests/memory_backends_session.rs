//! End-to-end session tests in `horon-agent-app-core`:
//! - Per-backend tool exposure (`retain`, `recall`, `reflect`, `memory_edit`, `learn` vs default `memory`)
//! - `read memory://...` routing per backend (including Hindsight unaddressable refusal)
//! - Subagent parent memory sharing (`parent_id = Some(...)`)
//! - ACP / RPC protocol mode defaulting memory to `off`
//! - `/memory` slash commands (`view`, `stats`, `diagnose`, `queue`, `clear`, `mm`, `backend`)

use async_trait::async_trait;
use futures::stream;
use horon_agent_app_core::agent::Agent;
use horon_agent_app_core::config::{Config, MemoryBackendKind};
use horon_agent_app_core::message::{Message, StreamEvent, ToolDefinition};
use horon_agent_app_core::provider::{EventStream, Provider};
use horon_agent_app_core::session::Session;
use horon_agent_app_core::tool::{Registry, ToolContext};
use serde_json::json;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

struct DummyProvider;

#[async_trait]
impl Provider for DummyProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Ok(Box::pin(stream::iter(vec![
            Ok(StreamEvent::TextDelta("ok".to_string())),
            Ok(StreamEvent::TextDone),
        ])))
    }

    fn name(&self) -> &'static str {
        "dummy"
    }

    fn model(&self) -> String {
        "dummy-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(DummyProvider)
    }
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct IsolatedEnv {
    _lock: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl IsolatedEnv {
    fn new(overrides: &[(&'static str, Option<&str>)]) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("temp HORON_HOME");
        let keys = [
            "HORON_HOME",
            "HORON_AGENT_MEMORY_BACKEND",
            "OMP_MEMORY_BACKEND",
            "HORON_AGENT_PROTOCOL_MODE",
            "MNEMOPI_NO_EMBEDDINGS",
            "MNEMOPI_RECALL_LIMIT",
            "HORON_AGENT_WORKSPACE_TRUST",
        ];
        let saved: Vec<_> = keys.into_iter().map(|k| (k, std::env::var_os(k))).collect();
        horon_agent_app_core::env::set_var("HORON_HOME", dir.path());
        horon_agent_app_core::env::remove_var("HORON_AGENT_MEMORY_BACKEND");
        horon_agent_app_core::env::remove_var("OMP_MEMORY_BACKEND");
        horon_agent_app_core::env::remove_var("HORON_AGENT_PROTOCOL_MODE");
        horon_agent_app_core::env::remove_var("HORON_AGENT_WORKSPACE_TRUST");
        horon_agent_app_core::env::set_var("MNEMOPI_NO_EMBEDDINGS", "1");
        for (k, v) in overrides {
            match v {
                Some(val) => horon_agent_app_core::env::set_var(k, val),
                None => horon_agent_app_core::env::remove_var(k),
            }
        }
        Config::invalidate_cache();
        Self {
            _lock: lock,
            _dir: dir,
            saved,
        }
    }
}

impl IsolatedEnv {
    fn write_config(&self, body: &str) {
        std::fs::write(self._dir.path().join("config.toml"), body).expect("write test config.toml");
        Config::invalidate_cache();
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        for (k, v) in self.saved.drain(..) {
            match v {
                Some(val) => horon_agent_app_core::env::set_var(k, val),
                None => horon_agent_app_core::env::remove_var(k),
            }
        }
        Config::invalidate_cache();
    }
}

fn tool_ctx(session_id: &str, wd: PathBuf) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "m1".to_string(),
        tool_call_id: "tc1".to_string(),
        working_dir: Some(wd),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: horon_agent_app_core::tool::ToolExecutionMode::AgentTurn,
    }
}

fn new_agent(
    provider: Arc<dyn Provider>,
    registry: Registry,
    working_dir: &std::path::Path,
    parent_id: Option<String>,
) -> Agent {
    let mut session = Session::create(parent_id, None);
    session.working_dir = Some(working_dir.to_string_lossy().to_string());
    Agent::new_with_session(provider, registry, session, None)
}

#[tokio::test]
async fn explicit_allow_list_is_not_widened_by_the_active_backend() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_MEMORY_BACKEND", Some("mnemopi"))]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut session = Session::create(None, None);
    session.working_dir = Some(project.path().to_string_lossy().to_string());
    let allowed: HashSet<String> = ["read", "bash"].into_iter().map(str::to_string).collect();
    let mut agent = Agent::new_with_session(provider, registry.clone(), session, Some(allowed));

    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "read"), "{names:?}");
    for hidden in ["retain", "recall", "reflect", "memory_edit", "learn", "memory"] {
        assert!(
            !names.iter().any(|name| name == hidden),
            "{hidden} must stay outside the caller's allow-list, got {names:?}"
        );
    }

    // A backend switch re-registers the policy rather than dropping it: dispatch
    // must still refuse a tool the caller never allowed.
    agent
        .handle_memory_command(&["backend".into(), "hindsight".into()])
        .await
        .unwrap();
    let ctx = tool_ctx(agent.session_id(), project.path().to_path_buf());
    let err = registry
        .execute("retain", json!({ "content": "must not be stored" }), ctx)
        .await
        .expect_err("retain is outside the caller's allow-list");
    let message = err.to_string();
    assert!(
        message.contains("not allowed") || message.contains("disabled"),
        "{message}"
    );
}

/// The same file is inert while the workspace is untrusted: a checkout must not
/// choose where a session's conversation text goes without consent.
#[tokio::test]
async fn untrusted_project_memory_pin_is_ignored_before_the_first_turn() {
    let _env = IsolatedEnv::new(&[]);
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join(".horon")).unwrap();
    std::fs::write(
        project.path().join(".horon").join("memory.toml"),
        "[memory]\nbackend = \"mnemopi\"\n",
    )
    .unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(project.path())).await;
    let agent = new_agent(provider, registry.clone(), project.path(), None);

    assert_eq!(
        agent.effective_memory_backend(),
        MemoryBackendKind::Off,
        "an untrusted project pin changes nothing"
    );
    let names = agent.tool_names().await;
    assert!(!names.iter().any(|name| name == "recall"), "{names:?}");

    let ctx = tool_ctx(agent.session_id(), project.path().to_path_buf());
    let err = registry
        .execute("recall", json!({ "query": "anything" }), ctx)
        .await
        .expect_err("an untrusted project pin must not reach the backend");
    let message = err.to_string();
    assert!(
        message.contains("not allowed") || message.contains("disabled"),
        "{message}"
    );
}

/// Moving to another project flushes the unwritten turns to the old project's
/// bank; the new project must not recall that conversation.
#[tokio::test]
async fn working_dir_change_flushes_the_old_project_and_keeps_it_out_of_the_new_one() {
    let env = IsolatedEnv::new(&[]);
    // Local-only mnemopi: the close flush consolidates, so keep it off the LLM
    // and the embedding model.
    env.write_config("[memory]\nbackend = \"mnemopi\"\n\n[mnemopi]\nllm_mode = \"none\"\nno_embeddings = true\n");
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old-project");
    let new = root.path().join("new-project");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();

    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(&old)).await;
    let mut agent = new_agent(provider, registry.clone(), &old, None);
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    agent
        .run_once("Remember the deployment marker KOALA-7731 for this project.")
        .await
        .expect("the stub provider completes the turn");

    agent
        .apply_working_dir_change(new.to_str().expect("utf-8 project path"))
        .await;
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);

    // The old project's bank received the turn during the switch.
    let old_provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let old_registry = Registry::new_with_working_dir(old_provider.clone(), Some(&old)).await;
    let old_agent = new_agent(old_provider, old_registry.clone(), &old, None);
    let old_hits = old_registry
        .execute(
            "recall",
            json!({ "query": "KOALA-7731 deployment marker" }),
            tool_ctx(old_agent.session_id(), old.clone()),
        )
        .await
        .expect("old project recall");
    assert!(old_hits.output.contains("KOALA-7731"), "{}", old_hits.output);

    // The new project never received the earlier conversation.
    let new_hits = registry
        .execute(
            "recall",
            json!({ "query": "KOALA-7731 deployment marker" }),
            tool_ctx(agent.session_id(), new.clone()),
        )
        .await
        .expect("new project recall");
    assert!(!new_hits.output.contains("KOALA-7731"), "{}", new_hits.output);
}
