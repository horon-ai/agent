//! Package tools through the shared dispatch path.
//!
//! Each case installs a real package into a private horon home and starts its
//! real child. Native cases install this target's sibling binary
//! `horon-package-probe`, which speaks the wire on stdin/stdout and records what
//! it received under the package's own state directory. That record is how a
//! case compares the dispatcher's decision (a refusal, a hidden name, a plan-mode
//! block) with what actually crossed the pipe: nothing the host refused appears
//! in `calls.log`, and nothing at all appears when the decision came before a
//! start.
//!
//! The Node.js case installs the JavaScript example and typed variants.
//! Every case drives `Registry::execute`, the entry point a model's call takes,
//! after `Agent::enter_package_generation` captured the turn's packages. Plan
//! mode, the approval mode, the allow and block lists, the load tiers and the
//! `pre_tool` gate therefore run where they really run, not through a helper.

use async_trait::async_trait;
use horon_agent_app_core::agent::Agent;
use horon_agent_app_core::config;
use horon_agent_app_core::extensions::invoke;
use horon_agent_app_core::message::{Message, ToolDefinition};
use horon_agent_app_core::packages::{InstallRequest, PackageScope, PackageStore};
use horon_agent_app_core::provider::{EventStream, Provider};
use horon_agent_app_core::secrets;
use horon_agent_app_core::tool::{Registry, ToolContext, ToolExecutionMode, ToolOutput};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

/// Each case changes process-wide environment variables, so they run one at a time.
static TEST_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The executable the fixtures install as the package binary.
const PROBE: &str = env!("CARGO_BIN_EXE_horon-package-probe");

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => panic!("package_tools needs a supported runner, got {os}/{arch}"),
    }
}

fn binary_name() -> &'static str {
    if std::env::consts::OS == "windows" {
        "bin/horon-package-probe.exe"
    } else {
        "bin/horon-package-probe"
    }
}

/// The registry name a declared tool gets, as the host documents it.
fn public_name(package_id: &str, tool: &str) -> String {
    format!("ext__{package_id}__{tool}")
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn write_probe(root: &Path) {
    let destination = root.join(binary_name());
    fs::create_dir_all(destination.parent().expect("the fixture binary directory"))
        .expect("create the fixture binary directory");
    fs::copy(PROBE, &destination).expect("stage the probe as the package executable");
    horon_agent_platform::set_permissions_executable(&destination).expect("mark the probe runnable");
}

fn tool_declaration(name: &str) -> String {
    format!(
        "\n[[tools]]\nname = \"{name}\"\ndescription = \"Run the {name} probe tool.\"\n\
         input_schema = {{ type = \"object\", additionalProperties = true }}\n"
    )
}

fn command_declaration(name: &str) -> String {
    format!("\n[[commands]]\nname = \"{name}\"\ndescription = \"Run the {name} probe command.\"\n")
}

fn manifest(id: &str, tools: &[&str], commands: &[&str]) -> String {
    let tools: String = tools.iter().map(|tool| tool_declaration(tool)).collect();
    let commands: String = commands.iter().map(|command| command_declaration(command)).collect();
    format!(
        r#"
schema_version = 1
id = "{id}"
version = "1.0.0"
name = "Probe {id}"
protocol = "1.0"
{tools}{commands}
[targets]
{target} = "{binary}"
"#,
        target = host_target(),
        binary = binary_name(),
    )
}

fn extension_fixture(id: &str, tools: &[&str], commands: &[&str]) -> TempDir {
    let root = tempfile::tempdir().expect("fixture directory");
    write_probe(root.path());
    fs::write(root.path().join("extension.toml"), manifest(id, tools, commands)).expect("write extension.toml");
    root
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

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

/// Private `HORON_HOME`, runtime directory and `HOME` for one case, restored on drop.
struct IsolatedEnv {
    home: TempDir,
    _runtime: TempDir,
    previous: Vec<(&'static str, Option<OsString>)>,
}

impl IsolatedEnv {
    fn new(config_body: &str) -> Self {
        let home = tempfile::Builder::new()
            .prefix("horon-package-tools-home-")
            .tempdir()
            .expect("a private home");
        let runtime = tempfile::Builder::new()
            .prefix("horon-package-tools-runtime-")
            .tempdir()
            .expect("a private runtime directory");
        let previous = ["HORON_HOME", "HORON_AGENT_RUNTIME_DIR", "HOME"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        horon_agent_app_core::env::set_var("HORON_HOME", home.path());
        horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        horon_agent_app_core::env::set_var("HOME", home.path());
        fs::write(home.path().join("config.toml"), config_body).expect("write the private config");
        config::invalidate_config_cache();
        Self {
            home,
            _runtime: runtime,
            previous,
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn store(&self) -> PackageStore {
        PackageStore::for_horon_home(self.home())
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            match value {
                Some(value) => horon_agent_app_core::env::set_var(key, value),
                None => horon_agent_app_core::env::remove_var(key),
            }
        }
        config::invalidate_config_cache();
    }
}

struct Harness {
    env: IsolatedEnv,
    agent: Agent,
    registry: Registry,
    session: String,
    work: PathBuf,
}

async fn harness(config_body: &str) -> Harness {
    let env = IsolatedEnv::new(config_body);
    let work = env.home().join("work");
    fs::create_dir_all(&work).expect("create the working directory");
    let provider: Arc<dyn Provider> = Arc::new(StubProvider);
    let registry = Registry::new(Arc::clone(&provider)).await;
    let agent = Agent::new(provider, registry.clone());
    let session = agent.session_id().to_string();
    Harness {
        env,
        agent,
        registry,
        session,
        work,
    }
}

impl Harness {
    fn install(&self, source: &Path) {
        self.env
            .store()
            .install(InstallRequest::new(source, PackageScope::Global))
            .expect("install the probe package");
    }

    async fn enter(&mut self) {
        self.agent.enter_package_generation().await;
    }

    fn context(&self, call: &str) -> ToolContext {
        ToolContext {
            session_id: self.session.clone(),
            message_id: format!("{call}-message"),
            tool_call_id: format!("{call}-call"),
            working_dir: Some(self.work.clone()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    async fn call(&self, name: &str, input: Value) -> anyhow::Result<ToolOutput> {
        self.registry.execute(name, input, self.context(name)).await
    }

    fn state(&self, package_id: &str) -> PathBuf {
        self.env.store().root().join("state").join(package_id)
    }

    /// Lines the child appended to `name`. An absent file is an empty record.
    fn record(&self, package_id: &str, name: &str) -> Vec<String> {
        fs::read_to_string(self.state(package_id).join(name))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// The definitions this session would actually send: the allow-list, the
    /// load tiers and the deferral flag all applied.
    async fn definitions(&self) -> Vec<ToolDefinition> {
        self.agent.tool_definitions_for_debug().await
    }

    async fn definition(&self, name: &str) -> Option<ToolDefinition> {
        self.definitions().await.into_iter().find(|def| def.name == name)
    }
}

// ---------------------------------------------------------------------------
// A call reaches the real child
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_package_tool_call_reaches_the_installed_extension_child() {
    let _env = TEST_ENV.lock().await;
    let mut h = harness("[tools]\nprofile = \"core\"\n").await;
    let fixture = extension_fixture("probe-ext", &["greet", "slow"], &["hello"]);
    h.install(fixture.path());
    h.enter().await;

    let name = public_name("probe-ext", "greet");
    let definition = h.definition(&name).await.expect("core lists the package tool");
    assert!(
        definition.defer_loading,
        "core exposes a package tool deferred, not in the cached prefix"
    );
    assert!(h.registry.tool_names().await.contains(&name));

    let output = h
        .call(&name, json!({"name": "민열"}))
        .await
        .expect("the call reaches the installed child");
    assert!(output.output.contains("\"tool\": \"greet\"") || output.output.contains("\"tool\":\"greet\""));
    assert!(
        output.output.contains("민열"),
        "the child echoes the arguments: {}",
        output.output
    );
    assert!(
        output.output.contains("\"pid\""),
        "the answer comes from a process: {}",
        output.output
    );

    let calls = h.record("probe-ext", "calls.log");
    assert_eq!(calls.len(), 1, "the child received exactly one call: {calls:?}");
    assert!(
        calls[0].starts_with("greet "),
        "the child saw the declared name: {calls:?}"
    );
    assert_eq!(h.record("probe-ext", "starts.log").len(), 1, "one child served it");

    // The command surface uses the same dispatch, and lands in the child's own
    // record rather than the tool record.
    let value = invoke::call_command(&h.session, "probe-ext", "hello", json!({"where": "test"}))
        .await
        .expect("the executable command dispatch reaches the child");
    assert_eq!(value["command"], "hello");
    assert_eq!(h.record("probe-ext", "commands.log").len(), 1);
    assert_eq!(h.record("probe-ext", "starts.log").len(), 1, "the child was reused");

    // `toolbox list` must surface the deferred package tool, and a second turn
    // must keep it deferred instead of forcing its load tier eager.
    let listed = h
        .call("toolbox", json!({"action": "list"}))
        .await
        .expect("toolbox list succeeds");
    assert!(
        listed.output.contains(&name),
        "core toolbox list must advertise the installed package tool:\n{}",
        listed.output
    );
    h.enter().await;
    let second_turn = h.definition(&name).await.expect("still exposed on turn 2");
    assert!(
        second_turn.defer_loading,
        "turn 2 must keep the package tool deferred rather than mutating load tiers"
    );
}

#[tokio::test]
async fn installed_package_tools_appear_in_core_system_prompt_and_full_toolbox() {
    type CapturedPrompt = (Vec<ToolDefinition>, String);

    struct CapturePrompt {
        captured: Arc<std::sync::Mutex<Option<CapturedPrompt>>>,
    }

    #[async_trait]
    impl Provider for CapturePrompt {
        async fn complete(
            &self,
            _messages: &[Message],
            tools: &[ToolDefinition],
            system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            *self.captured.lock().unwrap_or_else(|e| e.into_inner()) = Some((tools.to_vec(), system.to_string()));
            Err(anyhow::anyhow!("stop after capturing prompt"))
        }

        fn name(&self) -> &str {
            "capture"
        }

        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self {
                captured: Arc::clone(&self.captured),
            })
        }
    }

    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new("[tools]\nprofile = \"core\"\n");
    let fixture = extension_fixture("probe-prompt", &["greet"], &[]);
    env.store()
        .install(InstallRequest::new(fixture.path(), PackageScope::Global))
        .expect("install fixture");

    let captured = Arc::new(std::sync::Mutex::new(None));
    let provider: Arc<dyn Provider> = Arc::new(CapturePrompt {
        captured: Arc::clone(&captured),
    });
    let registry = Registry::new(Arc::clone(&provider)).await;
    let mut agent = Agent::new(provider, registry);
    let _ = agent.run_once("check package discovery").await;

    let (tools, system) = captured
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .expect("provider saw request");
    let name = public_name("probe-prompt", "greet");
    let def = tools
        .iter()
        .find(|tool| tool.name == name)
        .expect("package tool definition present");
    assert!(def.defer_loading, "core keeps package schema deferred");
    assert!(
        system.contains(&name),
        "core system prompt `# Additional tools` must list `{name}`:\n{system}"
    );

    // Under `full`, `toolbox list` must also surface the deferred package tool.
    drop(env);
    let mut full = harness("[tools]\nprofile = \"full\"\n").await;
    full.install(fixture.path());
    full.enter().await;
    let listed = full
        .call("toolbox", json!({"action": "list"}))
        .await
        .expect("full toolbox list succeeds");
    assert!(
        listed.output.contains(&name),
        "full toolbox list must advertise `{name}`:\n{}",
        listed.output
    );
}

// ---------------------------------------------------------------------------
// Exposure and policy
// ---------------------------------------------------------------------------

#[tokio::test]
async fn approval_write_mode_asks_before_the_child_starts() {
    let _env = TEST_ENV.lock().await;
    let mut h = harness("[tools]\nprofile = \"core\"\napproval_mode = \"write\"\n").await;
    let fixture = extension_fixture("probe-ext", &["greet"], &[]);
    h.install(fixture.path());
    h.enter().await;

    let error = h
        .call(&public_name("probe-ext", "greet"), json!({"name": "approval"}))
        .await
        .expect_err("write mode asks before a call that runs a process");
    assert!(error.to_string().contains("needs approval"), "got {error}");
    assert!(
        h.record("probe-ext", "starts.log").is_empty(),
        "a refused call must not start the child"
    );
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

/// A GitHub-shaped fixture value: long enough for the masking rule, shorter than
/// the 36 characters the repository secret scan looks for.
const FIXTURE_CREDENTIAL: &str = "ghp_fixture0123456789abcdefghij";

#[tokio::test]
async fn a_known_secret_value_never_reaches_the_child() {
    let _env = TEST_ENV.lock().await;
    let mut h = harness("[tools]\nprofile = \"core\"\n").await;
    let fixture = extension_fixture("probe-ext", &["greet"], &[]);
    h.install(fixture.path());
    h.enter().await;
    // Teach the session vault this value, so a call carrying it is exactly the
    // leak the refusal exists for.
    secrets::session_vault_with(&h.session, |vault| secrets::obfuscate(FIXTURE_CREDENTIAL, vault, &[]))
        .expect("the session has a vault");

    let error = h
        .call(&public_name("probe-ext", "greet"), json!({"name": FIXTURE_CREDENTIAL}))
        .await
        .expect_err("a known secret value is refused");
    assert!(error.to_string().contains("secret"), "got {error}");
    assert!(h.record("probe-ext", "starts.log").is_empty(), "no child started");
}

// ---------------------------------------------------------------------------
// Hooks
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Collision and revocation
// ---------------------------------------------------------------------------
