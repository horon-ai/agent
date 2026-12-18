//! Fixtures for package-declared MCP servers (issue #648).
//!
//! Each scenario installs a real plugin into a private horon home. The plugin's
//! executable is this target's sibling binary `horon-package-probe`, so the
//! installer validates it and the host starts a real supervised child in `mcp`
//! mode; every answer carries the child's pid so a scenario can tell a fresh
//! child from the one it replaced.
//!
//! Two servers are covered, because the contract differs:
//!
//! - `stdio` runs `horon-package-probe` through package supervision, and every
//!   answer carries the child's pid so a scenario can tell a fresh child from
//!   the one it replaced;
//! - `remote` only refers to a user server, which [`RemoteServer`] stands in for:
//!   a loopback Streamable-HTTP MCP endpoint the scenario writes into the user's
//!   own `mcp.json`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use horon_agent_app_core::agent::Agent;
use horon_agent_app_core::mcp::dispatch_name;
use horon_agent_app_core::message::{Message, ToolDefinition};
use horon_agent_app_core::packages::{InstallRequest, PackageRecord, PackageScope, PackageStore};
use horon_agent_app_core::provider::{EventStream, Provider};
use horon_agent_app_core::session::Session;
use horon_agent_app_core::tool::{Registry, ToolOutput};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
/// The executable the fixtures install as the package binary.
const PROBE: &str = env!("CARGO_BIN_EXE_horon-package-probe");
/// Outer safety deadline while awaiting a registration or teardown event.
const CONNECT_DEADLINE: Duration = Duration::from_secs(60);
/// Definition file of the fixture plugin.
const DEFINITIONS: &str = "resources/mcp/servers.json";

// ---------------------------------------------------------------------------
// Plugin fixtures
// ---------------------------------------------------------------------------

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => panic!("package_mcp needs a supported runner, got {os}/{arch}"),
    }
}

fn binary_name() -> &'static str {
    if std::env::consts::OS == "windows" {
        "bin/horon-package-probe.exe"
    } else {
        "bin/horon-package-probe"
    }
}

/// A `stdio` entry that runs `horon-package-probe` in `mcp` mode.
fn stdio_definition() -> Value {
    json!({
        "type": "stdio",
        "mode": "mcp"
    })
}

/// Write a plugin fixture whose declared servers are `servers`.
///
/// The executable is `horon-package-probe`, staged under the extension's target
/// directory exactly like a released package, so `validate_package` checks it as
/// it checks any other package.
fn plugin_fixture(id: &str, version: &str, servers: Value) -> TempDir {
    let root = tempdir().expect("fixture directory");
    let binary = binary_name();
    let destination = root.path().join("native").join(binary);
    fs::create_dir_all(destination.parent().expect("the fixture binary directory"))
        .expect("create the fixture binary directory");
    fs::copy(PROBE, &destination).expect("stage the probe as the package executable");
    horon_agent_platform::set_permissions_executable(&destination).expect("mark the package executable runnable");
    fs::write(
        root.path().join("native/extension.toml"),
        format!(
            r#"
schema_version = 1
id = "{id}"
version = "{version}"
name = "MCP {id}"
protocol = "1.0"
[targets]
{target} = "{binary}"
"#,
            target = host_target(),
        ),
    )
    .expect("write extension.toml");
    fs::create_dir_all(root.path().join("resources/mcp")).expect("create the definition directory");
    fs::write(
        root.path().join(DEFINITIONS),
        serde_json::to_string_pretty(&json!({ "mcpServers": servers })).expect("serialize the definitions"),
    )
    .expect("write the MCP definitions");
    fs::write(
        root.path().join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "{id}"
version = "{version}"
name = "Plugin {id}"
extension = "native/extension.toml"
[resources]
mcp = ["{DEFINITIONS}"]
"#
        ),
    )
    .expect("write plugin.toml");
    root
}

// ---------------------------------------------------------------------------
// A stand-in for a user-configured remote MCP server
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Scenario harness
// ---------------------------------------------------------------------------

/// A provider for building an agent. No scenario gets a model answer: the turn
/// boundary these cases test runs before the first request.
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
        Err(anyhow::anyhow!("the stub provider never answers"))
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

/// An isolated home, its package area, and the user's own MCP config.
struct Scenario {
    env: super::IsolatedEnv,
    store: PackageStore,
}

impl Scenario {
    /// A scenario on a fresh home. The caller holds the environment lock, so the
    /// process-wide `HORON_HOME` this reads belongs to this case.
    fn new() -> Self {
        let env = super::IsolatedEnv::new();
        let store = PackageStore::for_horon_home(env.home());
        Self { env, store }
    }

    fn home(&self) -> &Path {
        self.env.home()
    }

    fn install(&self, source: &Path, scope: PackageScope, replace: bool) -> PackageRecord {
        let request = InstallRequest::new(source, scope);
        self.store
            .install(if replace { request.replacing() } else { request })
            .expect("install the plugin fixture")
    }
}

/// One session whose turns capture the scenario's package generation.
struct Runner {
    agent: Agent,
}

impl Runner {
    fn new(registry: &Registry, allowed: Option<HashSet<String>>, workspace: Option<&Path>) -> Self {
        let mut session = Session::create(None, Some("package mcp".to_string()));
        session.working_dir = workspace.map(|dir| dir.display().to_string());
        let agent = Agent::new_with_session(Arc::new(StubProvider), registry.clone(), session, allowed);
        Self { agent }
    }

    /// Run one turn, which captures the package generation and refreshes the
    /// package MCP servers before the tool surface freezes. The stub provider
    /// cannot answer, so the turn itself reports an error; that happens after the
    /// boundary this fixture is about.
    async fn turn(&mut self) {
        let _ = self.agent.run_once("hello").await;
    }

    /// Call one registry alias on this session, the way a model would.
    async fn call(&self, working_dir: &Path, alias: &str, arguments: Value) -> anyhow::Result<ToolOutput> {
        let context = super::context(self.agent.session_id(), working_dir);
        self.agent.registry().execute(alias, arguments, context).await
    }
}

/// Wait until `alias` is registered.
async fn tool_appears(registry: &Registry, alias: &str) -> bool {
    wait_for_tool(registry, alias, CONNECT_DEADLINE, true).await
}

async fn wait_for_tool(registry: &Registry, alias: &str, limit: Duration, present: bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    let mut changes = registry.subscribe_mcp_surface();
    loop {
        let registered = registry.tool_names().await.iter().any(|name| name == alias);
        if registered == present {
            return true;
        }
        match tokio::time::timeout_at(deadline, changes.changed()).await {
            Ok(Ok(())) => continue,
            Ok(Err(_)) | Err(_) => return registry.tool_names().await.iter().any(|name| name == alias) == present,
        }
    }
}

/// The alias of one declared server's tool.
fn alias_of(package_id: &str, local: &str, tool: &str) -> String {
    dispatch_name(&format!("plugin_{package_id}_{local}"), tool)
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

/// A plugin's stdio server is registered under `plugin_<id>_<name>` and answers
/// a call with the pid of the supervised package child it runs.
#[tokio::test]
async fn package_mcp_stdio_server_registers_and_answers() {
    let _guard = super::TEST_ENV.lock().await;
    let scenario = Scenario::new();
    let fixture = plugin_fixture("mcp-serve", "1.0.0", json!({ "echo": stdio_definition() }));
    scenario.install(fixture.path(), PackageScope::Global, false);
    let registry = Registry::empty();
    let mut runner = Runner::new(&registry, None, None);
    runner.turn().await;

    let alias = alias_of("mcp-serve", "echo", "echo");
    assert!(
        tool_appears(&registry, &alias).await,
        "the package server was not registered: {:?}",
        registry.tool_names().await
    );
    let output = runner
        .call(scenario.home(), &alias, json!({ "text": "hi" }))
        .await
        .expect("the package tool answers");
    assert!(output.output.starts_with("pid="), "{}", output.output);
    assert!(output.output.ends_with("text=hi"), "{}", output.output);
}
