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
        ];
        let saved: Vec<_> = keys.into_iter().map(|k| (k, std::env::var_os(k))).collect();
        horon_agent_app_core::env::set_var("HORON_HOME", dir.path());
        horon_agent_app_core::env::remove_var("HORON_AGENT_MEMORY_BACKEND");
        horon_agent_app_core::env::remove_var("OMP_MEMORY_BACKEND");
        horon_agent_app_core::env::remove_var("HORON_AGENT_PROTOCOL_MODE");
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
async fn mnemopi_session_exposes_tools_shares_state_with_subagent_and_routes_memory_url() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_MEMORY_BACKEND", Some("mnemopi"))]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;

    let mut parent = new_agent(provider.clone(), registry.clone(), project.path(), None);
    assert_eq!(parent.effective_memory_backend(), MemoryBackendKind::Mnemopi);

    // Mnemopi backend exposes retain/recall/reflect/memory_edit/learn (not Wiki `memory`).
    let tool_names = registry.tool_names().await;
    for expected in ["retain", "recall", "reflect", "memory_edit", "learn"] {
        assert!(
            tool_names.iter().any(|n| n == expected),
            "missing {expected} in {tool_names:?}"
        );
    }

    // Parent retains via `retain` tool; child subagent (`parent_id = Some(parent.id)`) recalls it
    // and reads the full YAML frontmatter entry via `read memory://<id>`.
    let p_ctx = tool_ctx(parent.session_id(), project.path().to_path_buf());
    let retain_out = registry
        .execute(
            "retain",
            json!({
                "content": "Deployment invariant: always run migrations before starting API workers.",
                "tags": ["deploy"]
            }),
            p_ctx,
        )
        .await
        .expect("retain tool succeeds");
    let mem_id = retain_out
        .metadata
        .as_ref()
        .and_then(|m| m["ids"][0].as_str())
        .expect("retained id returned")
        .to_string();

    let child = new_agent(
        provider.clone(),
        registry.clone(),
        project.path(),
        Some(parent.session_id().to_string()),
    );
    let c_ctx = tool_ctx(child.session_id(), project.path().to_path_buf());
    let recall_out = registry
        .execute(
            "recall",
            json!({ "query": "migrations before API workers" }),
            c_ctx.clone(),
        )
        .await
        .expect("child recalls parent memory");
    assert!(recall_out.output.contains(&mem_id), "{}", recall_out.output);

    let read_out = registry
        .execute("read", json!({ "file_path": format!("memory://{mem_id}") }), c_ctx)
        .await
        .expect("read memory://<id> succeeds under mnemopi");
    assert!(read_out.output.contains("kind: working"), "{}", read_out.output);
    assert!(read_out.output.contains("always run migrations"));

    // `/memory` slash commands return backend-specific responses.
    let (_, stats_msg) = parent.handle_memory_command(&["stats".into()]).await.unwrap();
    assert!(stats_msg.contains("Mnemopi stats"), "{stats_msg}");
    let (_, queue_msg) = parent.handle_memory_command(&["queue".into()]).await.unwrap();
    assert!(
        queue_msg.contains("Memory queue is not available for the mnemopi backend"),
        "{queue_msg}"
    );
    let (_, mm_msg) = parent
        .handle_memory_command(&["mm".into(), "list".into()])
        .await
        .unwrap();
    assert_eq!(mm_msg, "Hindsight backend is not active for this session.");
}

#[tokio::test]
async fn protocol_mode_defaults_memory_off_and_runtime_backend_switch_updates_tools() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_PROTOCOL_MODE", Some("acp"))]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;

    let mut agent = new_agent(provider.clone(), registry.clone(), project.path(), None);
    assert_eq!(
        agent.effective_memory_backend(),
        MemoryBackendKind::Off,
        "ACP/RPC protocol mode must default memory to off"
    );
    let (_, stats_msg) = agent.handle_memory_command(&["stats".into()]).await.unwrap();
    assert!(stats_msg.contains("Memory backend is off"), "{stats_msg}");

    // Switching runtime backend to Hindsight updates tools and makes `read memory://<id>` report unaddressable.
    let (_, sw_msg) = agent
        .handle_memory_command(&["backend".into(), "hindsight".into()])
        .await
        .unwrap();
    assert!(sw_msg.contains("hindsight"), "{sw_msg}");
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Hindsight);
    let names = registry.tool_names().await;
    assert!(names.iter().any(|n| n == "recall"));
    assert!(names.iter().any(|n| n == "retain"));
    assert!(names.iter().any(|n| n == "reflect"));
    assert!(!names.iter().any(|n| n == "memory_edit"));

    let ctx = tool_ctx(agent.session_id(), project.path().to_path_buf());
    let err = registry
        .execute("read", json!({ "file_path": "memory://doc_123" }), ctx)
        .await
        .expect_err("Hindsight memory://<id> must return unaddressable guidance");
    assert!(err.to_string().contains("HINDSIGHT_UNADDRESSABLE"), "{err}");

    // `/memory mm` in protocol mode reports unsupported in ACP/RPC.
    let (_, mm_proto) = agent
        .handle_memory_command(&["mm".into(), "list".into()])
        .await
        .unwrap();
    assert!(mm_proto.contains("not supported in ACP/RPC"), "{mm_proto}");
}
