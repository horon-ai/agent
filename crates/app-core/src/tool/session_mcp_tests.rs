#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::*;
use crate::hosting::{HostingMode, HostingPolicy, HostingSection, TenantId};
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::mcp::{McpCallTool, McpSearchTool};
use crate::tool::{Tool, ToolContext};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
/// A JSON-RPC stdio MCP server labelled argv[1]. It writes its PID to argv[2]
/// before reading anything; mode `hang` never answers, so its handshake can
/// only end by cancellation; mode `block` answers the handshake but never a
/// `tools/call`, and writes `called` to argv[2] when one arrives. Both keep
/// argv[2] open until they die (see [`watch_fifo`]). `echo` replies with the
/// label, PID, cwd and arguments.
pub(crate) const STDIO_SERVER: &str = r#"
import json, os, sys
name, pid_file, mode = sys.argv[1], sys.argv[2], sys.argv[3]
handle = open(pid_file, 'w')
handle.write(str(os.getpid()) + '\n')
handle.flush()
if mode not in ('hang', 'block'):
    handle.close()
for line in sys.stdin:
    req = json.loads(line)
    method = req.get('method')
    if method == 'shutdown':
        break
    if mode == 'hang' or 'id' not in req:
        continue
    if mode == 'block' and method == 'tools/call':
        handle.write('called\n')
        handle.flush()
        continue
    reply = {'jsonrpc': '2.0', 'id': req['id']}
    if method == 'initialize':
        reply['result'] = {'protocolVersion': '2024-11-05', 'capabilities': {'tools': {}},
                           'serverInfo': {'name': name, 'version': '1'}}
    elif method == 'tools/list':
        reply['result'] = {'tools': [{'name': 'echo', 'description': name + ' echo',
                                      'inputSchema': {'type': 'object', 'properties': {
                                          'token': {'type': 'string'}}}}]}
    elif method == 'tools/call' and req['params']['name'] == 'echo':
        value = {'server': name, 'pid': os.getpid(), 'cwd': os.getcwd(),
                 'arguments': req['params'].get('arguments')}
        reply['result'] = {'content': [{'type': 'text', 'text': json.dumps(value)}], 'isError': False}
    else:
        reply['error'] = {'code': -32601, 'message': 'unknown method'}
    print(json.dumps(reply), flush=True)
"#;

pub(crate) fn python3_unavailable(test: &str) -> bool {
    let available = std::process::Command::new("python3")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !available {
        eprintln!("SKIP {test}: python3 is unavailable");
    }
    !available
}

pub(crate) fn stdio_server(name: &str, pid_file: &Path, mode: &str) -> SessionMcpServer {
    labelled_stdio_server(name, name, pid_file, mode)
}

/// [`stdio_server`] whose replies carry `label` instead of the server name, so
/// two servers registered under one name can be told apart.
fn labelled_stdio_server(name: &str, label: &str, pid_file: &Path, mode: &str) -> SessionMcpServer {
    SessionMcpServer {
        name: name.to_string(),
        transport: "stdio".to_string(),
        command: Some("python3".to_string()),
        args: vec![
            "-I".to_string(),
            "-S".to_string(),
            "-u".to_string(),
            "-c".to_string(),
            STDIO_SERVER.to_string(),
            label.to_string(),
            pid_file.display().to_string(),
            mode.to_string(),
        ],
        env: Vec::new(),
        url: None,
        headers: Vec::new(),
    }
}

pub(crate) fn read_pid(pid_file: &Path) -> u32 {
    std::fs::read_to_string(pid_file)
        .expect("the stub wrote its PID before the handshake")
        .trim()
        .parse()
        .expect("a numeric PID")
}

/// `kill -0`: whether a process with this PID still exists. Shutdown awaits
/// the child's exit, so a stopped server is reaped, not a zombie.
pub(crate) fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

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
        anyhow::bail!("stub provider must never be called")
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

struct TestEnv {
    _lock: std::sync::MutexGuard<'static, ()>,
    previous_home: Option<OsString>,
    dir: tempfile::TempDir,
}

impl TestEnv {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("isolated HORON_HOME");
        let previous_home = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            _lock: lock,
            previous_home,
            dir,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

/// The ACP connection the tests install as a session's owner.
pub(crate) const ACP_CONNECTION: &str = "conn-acp";

/// [`ACP_CONNECTION`] installed as the ACP owner of a session until dropped.
struct AcpOwner {
    session_id: String,
    token: u64,
}

impl Drop for AcpOwner {
    fn drop(&mut self) {
        acp_session::clear(&self.session_id, self.token);
    }
}

fn acp_owner(session_id: &str) -> AcpOwner {
    let (tx, _rx) = mpsc::unbounded_channel();
    AcpOwner {
        session_id: session_id.to_string(),
        token: acp_session::install(session_id, ACP_CONNECTION, tx),
    }
}

/// A turn started by [`ACP_CONNECTION`], the only turn that sees its servers.
fn acp_turn(session_id: &str) -> acp_session::TurnOwnership {
    let turn = acp_session::claim_turn(session_id, Some(ACP_CONNECTION));
    assert!(turn.is_owning(), "the ACP connection owns this turn");
    turn
}

async fn session_registry() -> Registry {
    session_registry_with(Vec::new()).await.0
}

/// A session registry whose configured manager connects `servers` and
/// registers their proxies the way a session's configured MCP startup does.
async fn session_registry_with(servers: Vec<(String, McpServerConfig)>) -> (Registry, Arc<RwLock<McpManager>>) {
    let registry = Registry::new(Arc::new(StubProvider)).await;
    let mut config = McpConfig::default();
    config.servers.extend(servers.iter().cloned());
    let configured = Arc::new(RwLock::new(McpManager::with_config(config)));
    registry
        .register(
            "mcp_search".to_string(),
            Arc::new(McpSearchTool::new(Arc::clone(&configured)).with_registry(&registry)) as Arc<dyn Tool>,
        )
        .await;
    registry
        .register(
            "mcp_call".to_string(),
            Arc::new(McpCallTool::new(Arc::clone(&configured)).with_registry(&registry)) as Arc<dyn Tool>,
        )
        .await;
    if !servers.is_empty() {
        for (name, config) in &servers {
            configured
                .read()
                .await
                .connect(name, config)
                .await
                .expect("configured server");
        }
        let tools = crate::mcp::create_mcp_tools(Arc::clone(&configured)).await;
        let connected = configured.read().await.connected_servers().await;
        registry.refresh_mcp_tools(tools, &connected).await;
    }
    (registry, configured)
}

/// The policy of an ordinary, unhosted process: every server is accepted.
fn no_hosting() -> HostingPolicy {
    HostingPolicy::default()
}

fn ready(registry: &Registry) -> BoxFuture<'static, Registry> {
    let registry = registry.clone();
    Box::pin(async move { registry })
}

pub(crate) fn context(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: horon_agent_tool_core::ToolExecutionMode::Direct,
    }
}

async fn next_status(events: &mut mpsc::UnboundedReceiver<ServerEvent>) -> Vec<String> {
    let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
        .await
        .expect("a session MCP server finished connecting")
        .expect("the event channel stays open");
    match event {
        ServerEvent::McpStatus { servers } => servers,
        other => panic!("expected McpStatus, got {other:?}"),
    }
}

async fn call_json(registry: &Registry, name: &str, input: Value, session_id: &str) -> Value {
    let output = registry
        .execute(name, input, context(session_id))
        .await
        .unwrap_or_else(|error| panic!("{name} failed: {error:#}"));
    serde_json::from_str(&output.output).unwrap_or_else(|_| panic!("{name} returned {}", output.output))
}

async fn mcp_tool_names(registry: &Registry) -> Vec<String> {
    let mut names: Vec<String> = registry
        .tool_names()
        .await
        .into_iter()
        .filter(|name| name.starts_with("mcp__"))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn configure_session_mcp_stdio_connects_and_registers_tools() {
    if python3_unavailable("configure_session_mcp_stdio_connects_and_registers_tools") {
        return;
    }
    let env = TestEnv::new();
    let registry = session_registry().await;
    let pid_file = env.path("editor.pid");
    let configs =
        server_configs(&no_hosting(), vec![stdio_server("editor", &pid_file, "serve")]).expect("a valid stdio server");
    assert!(!configs[0].1.shared, "editor servers are never shared");
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let _owner = acp_owner("session-a");
    let session = SessionMcp::start(
        "session-a",
        ACP_CONNECTION,
        configs,
        Some(env.dir.path().to_path_buf()),
        ready(&registry),
        events_tx,
    );

    assert_eq!(next_status(&mut events).await, ["editor:1"]);
    let _turn = acp_turn("session-a");
    let alias = crate::mcp::dispatch_name("editor", "echo");
    assert_eq!(mcp_tool_names(&registry).await, std::slice::from_ref(&alias));
    let reply = call_json(&registry, &alias, json!({"token": "direct"}), "session-a").await;
    let pid = read_pid(&pid_file);
    assert_eq!(reply["server"], "editor");
    assert_eq!(reply["pid"], pid);
    assert_eq!(reply["arguments"], json!({"token": "direct"}));
    assert_eq!(
        std::fs::canonicalize(reply["cwd"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(env.dir.path()).unwrap(),
        "the server runs in the session working directory"
    );

    let found = registry
        .execute("mcp_search", json!({"server": "editor"}), context("session-a"))
        .await
        .expect("mcp_search runs");
    assert!(found.output.contains(&alias), "mcp_search lists it: {}", found.output);
    let via_call = call_json(
        &registry,
        "mcp_call",
        json!({"server": "editor", "tool": "echo", "arguments": {"token": "via-call"}}),
        "session-a",
    )
    .await;
    assert_eq!(via_call["arguments"], json!({"token": "via-call"}));
    assert_eq!(via_call["pid"], pid);

    assert!(pid_alive(pid));
    session.shutdown().await;
    assert!(
        mcp_tool_names(&registry).await.is_empty(),
        "shutdown withdraws the tools"
    );
    assert!(!pid_alive(pid), "shutdown stops the server process");
}

/// Every way a turn reaches a tool, from a turn the installing ACP connection
/// did not start: nothing of the editor's servers is visible or callable.
async fn assert_editor_tools_hidden(registry: &Registry, session_id: &str, alias: &str, who: &str) {
    assert!(mcp_tool_names(registry).await.is_empty(), "{who}: tool_names");
    assert!(
        registry
            .definitions(None)
            .await
            .iter()
            .all(|definition| !definition.name.starts_with("mcp__")),
        "{who}: definitions"
    );
    assert!(
        registry
            .definitions_for_session(session_id)
            .await
            .iter()
            .all(|d| d.name != alias),
        "{who}: codemode definitions"
    );
    let search = registry
        .execute("mcp_search", json!({"server": "editor"}), context(session_id))
        .await
        .expect("mcp_search runs");
    assert!(!search.output.contains("echo"), "{who}: mcp_search {}", search.output);
    let call = registry
        .execute(
            "mcp_call",
            json!({"server": "editor", "tool": "echo", "arguments": {}}),
            context(session_id),
        )
        .await;
    assert!(call.is_err(), "{who}: mcp_call reached the editor server");
    let direct = registry
        .execute(alias, json!({}), context(session_id))
        .await
        .expect_err("a direct call is refused");
    assert!(format!("{direct:#}").contains("Unknown tool"), "{who}: {direct:#}");
    assert!(registry.mcp_identity_for_alias(alias).is_none(), "{who}: identity");
}

/// IS-12: a plain client attached to the ACP session, a daemon turn and a call
/// outside any turn cannot list or call the editor's servers; only the
/// installing connection's own turn can.
#[tokio::test]
async fn session_mcp_hidden_from_turns_the_acp_connection_did_not_start() {
    if python3_unavailable("session_mcp_hidden_from_turns_the_acp_connection_did_not_start") {
        return;
    }
    let env = TestEnv::new();
    let session_id = "session-plain-turn";
    let registry = session_registry().await;
    let _owner = acp_owner(session_id);
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let session = SessionMcp::start(
        session_id,
        ACP_CONNECTION,
        server_configs(
            &no_hosting(),
            vec![stdio_server("editor", &env.path("editor.pid"), "serve")],
        )
        .unwrap(),
        None,
        ready(&registry),
        events_tx,
    );
    assert_eq!(next_status(&mut events).await, ["editor:1"]);
    let alias = crate::mcp::dispatch_name("editor", "echo");

    {
        let _turn = acp_session::claim_turn(session_id, Some("conn-desktop"));
        assert_editor_tools_hidden(&registry, session_id, &alias, "plain client turn").await;
    }
    {
        let _turn = acp_session::claim_turn(session_id, None);
        assert_editor_tools_hidden(&registry, session_id, &alias, "daemon turn").await;
    }
    assert_editor_tools_hidden(&registry, session_id, &alias, "no turn").await;

    {
        let _turn = acp_turn(session_id);
        assert_eq!(mcp_tool_names(&registry).await, std::slice::from_ref(&alias));
        assert_eq!(
            registry.mcp_identity_for_alias(&alias),
            Some(("editor".into(), "echo".into()))
        );
        let reply = call_json(&registry, &alias, json!({}), session_id).await;
        assert_eq!(reply["server"], "editor");
    }
    session.shutdown().await;
}

// ---------------------------------------------------------------------------
// Hosted policy (issue #668)
// ---------------------------------------------------------------------------

/// A policy that refuses every child process and remote connection.
fn shared_worker_policy() -> HostingPolicy {
    let tenant = TenantId::parse("acme").expect("valid tenant id");
    HostingPolicy::new(HostingMode::SharedWorker, Some(tenant), &HostingSection::default()).expect("policy")
}

#[test]
fn a_shared_worker_refuses_the_editors_stdio_server() {
    let error = server_configs(
        &shared_worker_policy(),
        vec![stdio_server("editor", Path::new("/unused"), "serve")],
    )
    .expect_err("a shared worker refuses a session child");
    assert_eq!(
        error,
        "hosting policy 'shared-worker' refuses the session MCP stdio server 'editor': a shared worker serves \
         several customers from one process and never starts a child process for one of them"
    );
}

#[tokio::test]
async fn visible_mcp_server_counts_preserve_korean_and_hyphenated_server_names() {
    let _env = TestEnv::new();
    struct DeferredProvider;
    #[async_trait]
    impl Provider for DeferredProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            anyhow::bail!("stub provider must never be called")
        }
        fn name(&self) -> &str {
            "stub-deferred"
        }
        fn supports_deferred_tools(&self) -> bool {
            true
        }
        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(DeferredProvider)
        }
    }

    let provider: Arc<dyn Provider> = Arc::new(DeferredProvider);
    let registry = session_registry().await;

    struct DummyMcpTool {
        server: String,
        raw: String,
    }
    #[async_trait]
    impl Tool for DummyMcpTool {
        fn name(&self) -> &str {
            &self.raw
        }
        fn mcp_identity(&self) -> Option<(&str, &str)> {
            Some((&self.server, &self.raw))
        }
        fn description(&self) -> &str {
            "dummy"
        }
        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _ctx: ToolContext,
        ) -> anyhow::Result<crate::tool::ToolOutput> {
            Ok(crate::tool::ToolOutput::new("ok"))
        }
    }

    let kr_alias = crate::mcp::dispatch_name("한글서버", "한글_도구");
    let hy_alias = crate::mcp::dispatch_name("my-server", "ping");
    let tools: Vec<(String, Arc<dyn Tool>)> = vec![
        (
            kr_alias,
            Arc::new(DummyMcpTool {
                server: "한글서버".to_string(),
                raw: "한글_도구".to_string(),
            }),
        ),
        (
            hy_alias,
            Arc::new(DummyMcpTool {
                server: "my-server".to_string(),
                raw: "ping".to_string(),
            }),
        ),
    ];
    registry
        .refresh_mcp_tools(tools, &["한글서버".to_string(), "my-server".to_string()])
        .await;

    let agent = crate::agent::Agent::new(provider, registry);
    let counts = agent.visible_mcp_server_counts().await;
    assert_eq!(counts, vec!["my-server:1".to_string(), "한글서버:1".to_string()]);
}
