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
            "HORON_AGENT_RUNTIME_DIR",
            "HORON_AGENT_TEST_SESSION",
            "HORON_AGENT_DEBUG_CONTROL",
            "HORON_AGENT_WORKSPACE_TRUST",
        ];
        let saved: Vec<_> = keys.into_iter().map(|k| (k, std::env::var_os(k))).collect();
        horon_agent_app_core::env::set_var("HORON_HOME", dir.path());
        horon_agent_app_core::env::remove_var("HORON_AGENT_MEMORY_BACKEND");
        horon_agent_app_core::env::remove_var("OMP_MEMORY_BACKEND");
        horon_agent_app_core::env::remove_var("HORON_AGENT_PROTOCOL_MODE");
        horon_agent_app_core::env::remove_var("HORON_AGENT_RUNTIME_DIR");
        horon_agent_app_core::env::remove_var("HORON_AGENT_TEST_SESSION");
        horon_agent_app_core::env::remove_var("HORON_AGENT_DEBUG_CONTROL");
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

fn write_project_memory_pin(project: &std::path::Path, backend: &str) {
    std::fs::create_dir_all(project.join(".horon")).expect("project memory root");
    std::fs::write(
        project.join(".horon").join("memory.toml"),
        format!("[memory]\nbackend = \"{backend}\"\n"),
    )
    .expect("project memory pin");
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

#[tokio::test]
async fn switching_back_to_wiki_restores_the_memory_tool() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_MEMORY_BACKEND", Some("mnemopi"))]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut agent = new_agent(provider, registry, project.path(), None);

    let before = agent.tool_names().await;
    assert!(before.iter().any(|name| name == "recall"), "{before:?}");
    assert!(!before.iter().any(|name| name == "memory"), "{before:?}");

    let (_, reply) = agent
        .handle_memory_command(&["backend".into(), "wiki".into()])
        .await
        .unwrap();
    assert!(reply.contains("wiki"), "{reply}");
    let wiki = agent.tool_names().await;
    assert!(wiki.iter().any(|name| name == "memory"), "{wiki:?}");
    for hidden in ["retain", "recall", "reflect", "memory_edit", "learn"] {
        assert!(
            !wiki.iter().any(|name| name == hidden),
            "{hidden} must leave the surface with the wiki backend, got {wiki:?}"
        );
    }

    agent
        .handle_memory_command(&["backend".into(), "mnemopi".into()])
        .await
        .unwrap();
    let back = agent.tool_names().await;
    assert!(back.iter().any(|name| name == "recall"), "{back:?}");
    assert!(!back.iter().any(|name| name == "memory"), "{back:?}");
}

#[tokio::test]
async fn default_core_profile_joins_the_backend_tools() {
    let env = IsolatedEnv::new(&[("HORON_AGENT_MEMORY_BACKEND", Some("mnemopi"))]);
    env.write_config("[tools]\nprofile = \"core\"\n");
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;
    let agent = new_agent(provider, registry, project.path(), None);

    let names = agent.tool_names().await;
    for expected in ["recall", "retain", "reflect", "memory_edit"] {
        assert!(
            names.iter().any(|name| name == expected),
            "{expected} must join the open default surface, got {names:?}"
        );
    }
    assert!(!names.iter().any(|name| name == "memory"), "{names:?}");
}

#[tokio::test]
async fn caller_disabled_tool_stays_off_when_the_backend_supports_it() {
    let env = IsolatedEnv::new(&[("HORON_AGENT_MEMORY_BACKEND", Some("mnemopi"))]);
    env.write_config("[tools]\nprofile = \"core\"\ndisabled = [\"retain\"]\n");
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;
    let agent = new_agent(provider, registry, project.path(), None);

    let names = agent.tool_names().await;
    assert!(
        names.iter().any(|name| name == "recall"),
        "a supported tool the caller did not disable stays reachable, got {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "retain"),
        "the caller's disabled entry must win, got {names:?}"
    );
}

#[tokio::test]
async fn fresh_home_defaults_memory_off_and_existing_wiki_home_keeps_wiki() {
    let env = IsolatedEnv::new(&[]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;
    let agent = new_agent(provider.clone(), registry, project.path(), None);

    assert_eq!(
        agent.effective_memory_backend(),
        MemoryBackendKind::Off,
        "a home with no memory data is a fresh install and defaults to off"
    );
    let names = agent.tool_names().await;
    assert!(!names.iter().any(|name| name == "memory"), "{names:?}");
    drop(agent);

    let page = env
        ._dir
        .path()
        .join("memory")
        .join("wiki")
        .join("facts")
        .join("mem_1.md");
    std::fs::create_dir_all(page.parent().expect("page parent")).expect("wiki roots");
    std::fs::write(&page, "---\nid: mem_1\n---\nremembered before the update\n").expect("wiki page");
    Config::invalidate_cache();

    let registry = Registry::new(provider.clone()).await;
    let agent = new_agent(provider, registry, project.path(), None);
    assert_eq!(
        agent.effective_memory_backend(),
        MemoryBackendKind::Wiki,
        "an existing wiki store keeps the wiki backend"
    );
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "memory"), "{names:?}");
}

#[tokio::test]
async fn explicit_off_schedules_no_wiki_extraction_and_switching_back_restores_backend() {
    let env = IsolatedEnv::new(&[]);
    env.write_config("[memory]\nbackend = \"off\"\n");
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut agent = new_agent(provider, registry, project.path(), None);

    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Off);
    let err = agent
        .handle_memory_command(&["extract".into()])
        .await
        .expect_err("`/memory extract` must not reach the wiki extractor while memory is off");
    assert!(err.to_string().contains("wiki backend"), "{err}");

    // A round trip through a working backend and back recomputes the surface
    // each time; the resolved backend is not sticky.
    agent
        .handle_memory_command(&["backend".into(), "mnemopi".into()])
        .await
        .unwrap();
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    assert!(agent.tool_names().await.iter().any(|name| name == "recall"));
    agent
        .handle_memory_command(&["backend".into(), "wiki".into()])
        .await
        .unwrap();
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Wiki);
    assert!(agent.tool_names().await.iter().any(|name| name == "memory"));
}

/// The full RPC attach path: a separate protocol client subscribes to an
/// already-running daemon (started non-protocol, backend `mnemopi`) and its
/// stated protocol policy must reach that session. Closing the transport is a
/// real close, so the registered context is released.
#[tokio::test]
async fn rpc_subscribe_carries_protocol_memory_policy_to_a_running_daemon_and_close_releases_it() {
    use horon_agent_app_core::protocol::ServerEvent;
    use horon_agent_app_core::server;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let env = IsolatedEnv::new(&[]);
    env.write_config("[memory]\nbackend = \"mnemopi\"\n");
    let project = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
    horon_agent_app_core::env::set_var("HORON_AGENT_TEST_SESSION", "1");
    horon_agent_app_core::env::set_var("HORON_AGENT_DEBUG_CONTROL", "1");
    let socket = runtime.path().join("server.sock");
    let debug_socket = runtime.path().join("debug.sock");
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let server = server::Server::new_with_paths(provider, socket.clone(), debug_socket)
        .with_idle_reconnect_grace(Duration::ZERO);
    let handle = tokio::spawn(async move { server.run().await });

    let started = Instant::now();
    while server::connect_socket(&socket).await.is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "daemon did not open its socket"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let connection = server::connect_socket(&socket).await.expect("daemon socket");
    let (reader, mut writer) = connection.into_split();
    let mut reader = BufReader::new(reader);
    writer
        .write_all(
            format!(
                "{}\n",
                json!({
                    "type": "subscribe",
                    "id": 1,
                    "working_dir": project.path(),
                    "memory_protocol_mode": true,
                })
            )
            .as_bytes(),
        )
        .await
        .expect("subscribe frame");

    let mut session_id = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut line = String::new();
            assert!(
                reader.read_line(&mut line).await.expect("daemon frame") > 0,
                "unexpected EOF"
            );
            match serde_json::from_str::<ServerEvent>(&line).expect("daemon event") {
                ServerEvent::SessionId { session_id: id } => session_id = Some(id),
                ServerEvent::Done { id: 1 } => break,
                ServerEvent::Error { message, .. } => panic!("subscribe refused: {message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("subscribe settles");
    let session_id = session_id.expect("subscribe identifies the session");

    // The session was created in a non-protocol daemon (`mnemopi`), but the
    // subscription's protocol policy resolves it to `off`.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !horon_agent_app_core::memory_backends::session_context_for_tool(&session_id, None, None).is_protocol_mode {
        assert!(
            Instant::now() < deadline,
            "subscription protocol policy never reached the session"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ctx = horon_agent_app_core::memory_backends::session_context_for_tool(&session_id, None, None);
    let config = horon_agent_app_core::config::config();
    assert_eq!(ctx.effective_backend(config), MemoryBackendKind::Off);

    // Closing the transport is a real close: the registration is dropped, so a
    // later lookup no longer reports the protocol policy of this connection.
    drop(writer);
    drop(reader);
    let deadline = Instant::now() + Duration::from_secs(10);
    while horon_agent_app_core::memory_backends::session_context_for_tool(&session_id, None, None).is_protocol_mode {
        assert!(Instant::now() < deadline, "closed session kept its memory registration");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    handle.abort();
    let _ = handle.await;
}

/// A repository may pin `[memory] backend` in `.horon/memory.toml`. Once the
/// workspace is trusted, the very first session must resolve that backend, hold
/// its tools, and register a dispatch policy that matches — before any turn has
/// run and before anything recomputes the surface.
#[tokio::test]
async fn trusted_project_memory_pin_reaches_the_first_turn_tools() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_WORKSPACE_TRUST", Some("trust"))]);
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
        MemoryBackendKind::Mnemopi,
        "the trusted project pin decides the first session's backend"
    );
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "recall"), "{names:?}");
    assert!(!names.iter().any(|name| name == "memory"), "{names:?}");

    // The registered policy, not only the advertised list, agrees: the wiki
    // tool is refused and the pinned backend's tool is admitted.
    let ctx = tool_ctx(agent.session_id(), project.path().to_path_buf());
    let err = registry
        .execute("memory", json!({ "query": "anything" }), ctx.clone())
        .await
        .expect_err("the wiki tool is denied while the project pins mnemopi");
    let message = err.to_string();
    assert!(
        message.contains("not allowed") || message.contains("disabled"),
        "{message}"
    );
    registry
        .execute("recall", json!({ "query": "anything" }), ctx)
        .await
        .expect("the registered policy admits the pinned backend's recall tool");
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

/// A resubscribe can point one session at another project. Before the next
/// turn, the backend, advertised tools, registered policy, and the project that
/// tool calls resolve must all follow the new directory.
#[tokio::test]
async fn resubscribe_working_dir_change_moves_the_memory_surface() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_WORKSPACE_TRUST", Some("trust"))]);
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    write_project_memory_pin(first.path(), "wiki");
    write_project_memory_pin(second.path(), "mnemopi");
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(first.path())).await;
    let mut agent = new_agent(provider, registry.clone(), first.path(), None);

    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Wiki);
    assert!(agent.tool_names().await.iter().any(|name| name == "memory"));

    agent
        .apply_working_dir_change(second.path().to_str().expect("utf-8 project path"))
        .await;

    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "recall"), "{names:?}");
    assert!(!names.iter().any(|name| name == "memory"), "{names:?}");
    let routed = horon_agent_app_core::memory_backends::session_context_for_tool(agent.session_id(), None, None);
    assert_eq!(
        routed.working_dir.as_deref(),
        second.path().to_str(),
        "tool calls must resolve the new project"
    );

    let ctx = tool_ctx(agent.session_id(), second.path().to_path_buf());
    let err = registry
        .execute("memory", json!({ "query": "anything" }), ctx.clone())
        .await
        .expect_err("the wiki tool is denied in the new project");
    let message = err.to_string();
    assert!(
        message.contains("not allowed") || message.contains("disabled"),
        "{message}"
    );
    registry
        .execute("recall", json!({ "query": "anything" }), ctx)
        .await
        .expect("the new project's pin admits recall");
}

/// `horon-agent run` builds its session before it knows the project directory.
/// After setup the command adopts the shell's directory; that adoption alone
/// must bring in the trusted pin before the first turn.
#[tokio::test]
async fn one_shot_session_adopts_the_shell_project_pin_before_the_turn() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_WORKSPACE_TRUST", Some("trust"))]);
    let project = tempfile::tempdir().unwrap();
    write_project_memory_pin(project.path(), "mnemopi");
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(project.path())).await;
    let mut agent = Agent::new(provider, registry.clone());
    assert_eq!(
        agent.effective_memory_backend(),
        MemoryBackendKind::Off,
        "a session built without a directory has not seen the project yet"
    );

    // The one-shot command's post-setup step.
    agent
        .apply_working_dir_change(project.path().to_str().expect("utf-8 project path"))
        .await;

    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "recall"), "{names:?}");
    assert!(!names.iter().any(|name| name == "memory"), "{names:?}");
    let ctx = tool_ctx(agent.session_id(), project.path().to_path_buf());
    registry
        .execute("recall", json!({ "query": "anything" }), ctx)
        .await
        .expect("the adopted project's pin admits recall");
}

/// `/memory on` on a fresh home must choose a backend that is actually on.
#[tokio::test]
async fn memory_on_selects_a_real_backend_on_a_fresh_home() {
    let _env = IsolatedEnv::new(&[]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(project.path())).await;
    let mut agent = new_agent(provider, registry, project.path(), None);
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Off);

    let (data, message) = agent.handle_memory_command(&["on".into()]).await.unwrap();
    assert_eq!(data["enabled"], true, "{data}");
    assert_eq!(data["backend"], "wiki", "{data}");
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Wiki);
    assert!(message.contains("backend: wiki"), "{message}");
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "memory"), "{names:?}");
}

/// An explicit backend off is not a forgotten selection: enabling restores it.
#[tokio::test]
async fn explicit_backend_off_then_on_restores_the_selection() {
    let _env = IsolatedEnv::new(&[]);
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(project.path())).await;
    let mut agent = new_agent(provider, registry, project.path(), None);

    agent
        .handle_memory_command(&["backend".into(), "mnemopi".into()])
        .await
        .unwrap();
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    agent
        .handle_memory_command(&["backend".into(), "off".into()])
        .await
        .unwrap();
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Off);

    let (data, _) = agent.handle_memory_command(&["on".into()]).await.unwrap();
    assert_eq!(data["backend"], "mnemopi", "{data}");
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Mnemopi);
    let names = agent.tool_names().await;
    assert!(names.iter().any(|name| name == "recall"), "{names:?}");
}

/// A config that names off explicitly still yields a real backend when the
/// operator enables memory: the fallback policy is wiki. Toggle-on covers the
/// same path the client feature toggle uses.
#[tokio::test]
async fn config_memory_off_then_toggle_on_selects_the_policy_fallback() {
    let env = IsolatedEnv::new(&[]);
    env.write_config("[memory]\nbackend = \"off\"\n");
    let project = tempfile::tempdir().unwrap();
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(project.path())).await;
    let mut agent = new_agent(provider, registry, project.path(), None);
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Off);

    agent.handle_memory_command(&["off".into()]).await.unwrap();
    let (data, _) = agent.handle_memory_command(&["toggle".into()]).await.unwrap();
    assert_eq!(data["enabled"], true, "{data}");
    assert_eq!(data["backend"], "wiki", "{data}");
    assert_eq!(agent.effective_memory_backend(), MemoryBackendKind::Wiki);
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

/// Memory off/on spans and project moves land on the session at the same
/// history positions the retention cursors use, so a summarizer can drop the
/// off span and keep each project's turns apart.
#[tokio::test]
async fn memory_off_on_and_project_moves_are_recorded_as_session_epochs() {
    let _env = IsolatedEnv::new(&[("HORON_AGENT_MEMORY_BACKEND", Some("wiki"))]);
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first-project");
    let second = root.path().join("second-project");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();

    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(&first)).await;
    let mut agent = new_agent(provider, registry, &first, None);
    let session_id = agent.session_id().to_string();
    agent.run_once("first turn before memory is turned off").await.unwrap();
    agent.handle_memory_command(&["off".into()]).await.unwrap();
    agent.run_once("turn while memory is off").await.unwrap();
    agent.handle_memory_command(&["on".into()]).await.unwrap();
    agent
        .apply_working_dir_change(second.to_str().expect("utf-8 second project"))
        .await;
    agent.run_once("turn in the second project").await.unwrap();
    agent.mark_closed();

    let session = Session::load(&session_id).expect("load saved session");
    let epochs = session.working_dir_epochs();
    assert_eq!(epochs.len(), 2, "{epochs:?}");
    assert_eq!(epochs[0].dir.as_str(), first.to_str().unwrap());
    assert_eq!(epochs[0].start_position, 0);
    assert_eq!(epochs[1].dir.as_str(), second.to_str().unwrap());
    assert!(epochs[1].start_position > epochs[0].start_position, "{epochs:?}");
    assert_eq!(session.working_dir_at(0), Some(first.to_str().unwrap()));
    assert_eq!(
        session.working_dir_at(epochs[1].start_position),
        Some(second.to_str().unwrap())
    );

    let ranges = session.memory_off_ranges();
    assert_eq!(ranges.len(), 1, "{ranges:?}");
    let off = &ranges[0];
    let on_at = off.end_position.expect("the on transition closes the off span");
    assert!(off.start_position < on_at, "{ranges:?}");
    assert!(!session.memory_on_at(off.start_position), "{ranges:?}");
    assert!(!session.memory_on_at(on_at - 1), "{ranges:?}");
    assert!(session.memory_on_at(on_at), "{ranges:?}");

    // Recovering through the public restore path records the restart boundary
    // without inventing a new epoch or span, so save -> load keeps the same
    // contract a restart sees.
    let provider: Arc<dyn Provider> = Arc::new(DummyProvider);
    let registry = Registry::new_with_working_dir(provider.clone(), Some(&second)).await;
    let mut resumed = Agent::new(provider, registry);
    resumed.restore_session(&session_id).expect("restore saved session");
    resumed.mark_closed();
    let resumed_session = Session::load(&session_id).expect("reload restored session");
    assert_eq!(resumed_session.working_dir_epochs().len(), 2, "{resumed_session:?}");
    assert_eq!(resumed_session.memory_off_ranges().len(), 1, "{resumed_session:?}");
}
