//! Package slash commands through the daemon's runtime-command code.
//!
//! Every case installs a real package into a private horon home and drives
//! [`horon_agent_app_core::server::package_commands`], which is exactly the pair
//! `RuntimeCommand::PackageCommands` and `RuntimeCommand::PackageCommand`
//! dispatch to. The listing and the run therefore read the session snapshot the
//! turn boundary captured, not a test copy of that decision.
//!
//! An executable command starts the installed `horon-package-probe`, this
//! target's sibling binary: it speaks the wire protocol on stdin/stdout and
//! appends what it received under the package's own state directory, so a case
//! can compare the host's refusal with what actually crossed the pipe. A
//! refused command leaves `starts.log` and `calls.log` absent or empty.
//!
//! The socket daemon is not started here: one `Server::run` installs
//! process-wide state (IRC, the package catalog publisher, a disk-cleanup
//! thread), which no per-case test can own. Calling the two functions the
//! daemon calls keeps the behaviour under test and keeps each case isolated.

use horon_agent_app_core::config;
use horon_agent_app_core::packages::{InstallRequest, PackageScope, PackageStore};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Each case changes process-wide environment variables, so they run one at a time.
static TEST_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The executable the fixtures install as the package binary.
const PROBE: &str = env!("CARGO_BIN_EXE_horon-package-probe");

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => panic!("package_commands needs a supported runner, got {os}/{arch}"),
    }
}

fn binary_name() -> &'static str {
    if std::env::consts::OS == "windows" {
        "bin/horon-package-probe.exe"
    } else {
        "bin/horon-package-probe"
    }
}

fn write_probe(root: &Path) {
    let destination = root.join(binary_name());
    fs::create_dir_all(destination.parent().expect("the fixture binary directory"))
        .expect("create the fixture binary directory");
    fs::copy(PROBE, &destination).expect("stage the probe as the package executable");
    horon_agent_platform::set_permissions_executable(&destination).expect("mark the probe runnable");
}

fn extension_manifest(id: &str, commands: &[&str]) -> String {
    let mut declarations = String::new();
    for &command in commands {
        declarations.push_str(&format!(
            "\n[[commands]]\nname = \"{command}\"\ndescription = \"Run the {command} probe command.\"\n"
        ));
    }
    format!(
        r#"
schema_version = 1
id = "{id}"
version = "1.0.0"
name = "Probe {id}"
protocol = "1.0"
{declarations}
[targets]
{target} = "{binary}"
"#,
        target = host_target(),
        binary = binary_name(),
    )
}

fn plugin_manifest(id: &str, resources: &[&str]) -> String {
    let listed = resources
        .iter()
        .map(|path| format!("\"{path}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"
schema_version = 1
id = "{id}"
version = "1.0.0"
name = "Probe plugin {id}"
extension = "native/extension.toml"

[resources]
commands = [{listed}]
"#
    )
}

/// A plugin whose bundled extension declares `commands` and whose resources
/// name `declared`, writing the body of every `templates` entry.
fn plugin_fixture(id: &str, commands: &[&str], declared: &[&str], templates: &[(&str, &str)]) -> TempDir {
    let root = tempfile::tempdir().expect("fixture directory");
    fs::create_dir_all(root.path().join("native")).expect("create the bundled directory");
    write_probe(&root.path().join("native"));
    fs::write(
        root.path().join("native/extension.toml"),
        extension_manifest(id, commands),
    )
    .expect("write the bundled manifest");
    for &(path, body) in templates {
        let destination = root.path().join(path);
        fs::create_dir_all(destination.parent().expect("the template directory"))
            .expect("create the template directory");
        fs::write(&destination, body).expect("write the template");
    }
    fs::write(root.path().join("plugin.toml"), plugin_manifest(id, declared)).expect("write plugin.toml");
    root
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Private `HORON_HOME`, runtime directory and `HOME` for one case, restored on drop.
struct IsolatedEnv {
    home: TempDir,
    _runtime: TempDir,
    previous: Vec<(&'static str, Option<OsString>)>,
}

impl IsolatedEnv {
    fn new(config_body: &str) -> Self {
        let home = tempfile::Builder::new()
            .prefix("pc-home-")
            .tempdir()
            .expect("a private home");
        let runtime = tempfile::Builder::new()
            .prefix("pc-runtime-")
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

    fn store(&self) -> PackageStore {
        PackageStore::for_horon_home(self.home.path())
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

// ---------------------------------------------------------------------------
// Both kinds from one generation
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Install-time refusals
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_template_path_outside_the_package_root_is_refused() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new("[tools]\nprofile = \"core\"\n");

    let relative = plugin_fixture("probe-escape", &[], &["../escape.md"], &[]);
    let error = env
        .store()
        .install(InstallRequest::new(relative.path(), PackageScope::Global))
        .expect_err("a parent traversal is refused");
    assert_eq!(error.to_string(), "invalid package-relative path: ../escape.md");

    let absolute = plugin_fixture("probe-escape-abs", &[], &["/tmp/escape.md"], &[]);
    let error = env
        .store()
        .install(InstallRequest::new(absolute.path(), PackageScope::Global))
        .expect_err("an absolute path is refused");
    assert_eq!(error.to_string(), "invalid package-relative path: /tmp/escape.md");
}

// ---------------------------------------------------------------------------
// Runtime refusals
// ---------------------------------------------------------------------------
