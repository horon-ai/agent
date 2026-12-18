//! `horon package` driven through the real binary in a private horon home.
//!
//! Every case runs the released CLI surface with `HOME`, `HORON_HOME` and the
//! XDG directories pointed at a temporary directory, so nothing here reads or
//! writes the operator's real package area, provider configuration, sessions or
//! daemon sockets. The fixture executables are minimal headers that satisfy the
//! host's native-target check; they are only ever copied and hashed, never
//! started.
//!
//! The inbox cases call the store API directly because installing from the
//! inbox is a daemon-side pass (#643); they reuse the same fixtures.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use horon_agent::packages::{PackageKind, PackageScope, PackageState, PackageStore};
use horon_agent_platform::fs::make_owner_writable;
use horon_agent_platform::set_permissions_executable;
use tempfile::{TempDir, tempdir};

// ---------------------------------------------------------------------------
// Package fixtures
// ---------------------------------------------------------------------------

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => panic!("package_cli needs a supported runner, got {os}/{arch}"),
    }
}

fn binary_name() -> &'static str {
    if std::env::consts::OS == "windows" {
        "bin/child.exe"
    } else {
        "bin/child"
    }
}

/// A minimal executable whose header satisfies the host's native-target check.
fn host_bytes() -> Vec<u8> {
    let target = host_target();
    if target.ends_with("-darwin") {
        mach_o(target.starts_with("aarch64-"))
    } else if target.ends_with("-gnu") {
        elf(target.starts_with("aarch64-"))
    } else {
        pe(target.starts_with("aarch64-"))
    }
}

fn write_binary(path: &Path) {
    fs::write(path, host_bytes()).expect("write the fixture executable");
    set_permissions_executable(path).expect("mark the fixture executable");
}

fn mach_o(arm64: bool) -> Vec<u8> {
    let cpu: u32 = if arm64 { 0x0100_000c } else { 0x0100_0007 };
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0xfeed_facfu32.to_le_bytes());
    bytes.extend_from_slice(&cpu.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&24u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    // LC_BUILD_VERSION with platform 1 (macOS).
    bytes.extend_from_slice(&0x32u32.to_le_bytes());
    bytes.extend_from_slice(&24u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 32]);
    bytes
}

fn elf(arm64: bool) -> Vec<u8> {
    let machine: u16 = if arm64 { 183 } else { 62 };
    let loader: &[u8] = if arm64 {
        b"/lib/ld-linux-aarch64.so.1\0"
    } else {
        b"/lib64/ld-linux-x86-64.so.2\0"
    };
    let program_offset: usize = 64;
    let interpreter_offset: u64 = 120;
    let mut bytes = vec![0u8; interpreter_offset as usize];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[7] = 0;
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes[20..24].copy_from_slice(&[1, 0, 0, 0]);
    bytes[24..32].copy_from_slice(&0x0040_1000u64.to_le_bytes());
    bytes[32..40].copy_from_slice(&(program_offset as u64).to_le_bytes());
    bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    bytes[program_offset..program_offset + 4].copy_from_slice(&3u32.to_le_bytes());
    bytes[program_offset + 8..program_offset + 16].copy_from_slice(&interpreter_offset.to_le_bytes());
    bytes[program_offset + 32..program_offset + 40].copy_from_slice(&(loader.len() as u64).to_le_bytes());
    bytes.extend_from_slice(loader);
    bytes
}

fn pe(arm64: bool) -> Vec<u8> {
    let machine: u16 = if arm64 { 0xaa64 } else { 0x8664 };
    let mut bytes = vec![0u8; 64];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
    bytes.extend_from_slice(b"PE\0\0");
    bytes.extend_from_slice(&machine.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 12]);
    bytes.extend_from_slice(&112u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&0x020bu16.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 110]);
    bytes.extend_from_slice(&[0u8; 40]);
    bytes
}

fn write_extension_root(root: &Path, id: &str, version: &str) {
    fs::create_dir_all(root.join("bin")).expect("create the fixture binary directory");
    write_binary(&root.join(binary_name()));
    fs::write(
        root.join("extension.toml"),
        format!(
            r#"
schema_version = 1
id = "{id}"
version = "{version}"
name = "Hello {id}"
protocol = "1.0"
[targets]
{target} = "{binary}"
"#,
            target = host_target(),
            binary = binary_name(),
        ),
    )
    .expect("write extension.toml");
}

fn write_plugin_root(root: &Path, id: &str, version: &str) {
    write_extension_root(&root.join("native"), id, version);
    fs::write(root.join("rule.md"), "A package rule").expect("write the fixture resource");
    fs::write(
        root.join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "{id}"
version = "{version}"
name = "Plugin {id}"
extension = "native/extension.toml"
[resources]
rules = ["rule.md"]
"#
        ),
    )
    .expect("write plugin.toml");
}

/// Clear the read-only restriction a published copy carries, so a temporary
/// directory can clean itself up.
fn thaw(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        return;
    }
    drop(make_owner_writable(path, metadata.permissions()));
    if metadata.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            thaw(&entry.path());
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn canonical_text(path: &Path) -> String {
    path.canonicalize()
        .expect("the fixture path resolves")
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

/// A temporary horon home plus a temporary workspace the CLI runs inside.
struct Sandbox {
    home: TempDir,
    workspace: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            home: tempdir().expect("a temporary horon home"),
            workspace: tempdir().expect("a temporary workspace"),
        }
    }

    fn store(&self) -> PackageStore {
        PackageStore::for_horon_home(self.home.path())
    }

    fn extension_source(&self, directory: &str, id: &str, version: &str) -> PathBuf {
        let root = self.workspace.path().join(directory);
        write_extension_root(&root, id, version);
        root
    }

    fn plugin_source(&self, directory: &str, id: &str, version: &str) -> PathBuf {
        let root = self.workspace.path().join(directory);
        write_plugin_root(&root, id, version);
        root
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(self.workspace.path(), args)
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_horon-agent"))
            .current_dir(cwd)
            .env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("HORON_HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env("XDG_CACHE_HOME", self.home.path().join("cache"))
            .env("XDG_RUNTIME_DIR", self.home.path().join("runtime"))
            .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
            .env("HORON_AGENT_NON_INTERACTIVE", "1")
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .expect("run the horon-agent CLI")
    }

    fn home_entries(&self) -> Vec<String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(self.home.path()).expect("read the temporary horon home") {
            let entry = entry.expect("read the temporary horon home");
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        names
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        thaw(&self.home.path().join("packages"));
    }
}

fn assert_success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        text(&output.stdout),
        text(&output.stderr)
    );
    text(&output.stdout)
}

// ---------------------------------------------------------------------------
// CLI: install, list, verify
// ---------------------------------------------------------------------------

#[test]
fn installs_lists_and_verifies_both_kinds_without_provider_config() {
    let sandbox = Sandbox::new();
    let project = sandbox.workspace.path().join("project");
    fs::create_dir_all(&project).expect("create the project root");
    let extension = sandbox.extension_source("hello-src", "hello", "1.2.3");
    let plugin = sandbox.plugin_source("widget-src", "widget", "0.1.0");
    let native_executable = std::env::current_exe().expect("the native test executable path");
    for destination in [extension.join(binary_name()), plugin.join("native").join(binary_name())] {
        fs::copy(&native_executable, &destination).expect("copy the native executable into the package");
    }

    let output = sandbox.run(&[
        "package",
        "install",
        &path_text(&extension),
        "--project",
        &path_text(&project),
    ]);
    let stdout = assert_success(&output);
    assert_eq!(
        stdout.trim(),
        format!(
            "Installed hello 1.2.3 [extension, installed, project {}] from {}",
            canonical_text(&project),
            canonical_text(&extension)
        )
    );

    let output = sandbox.run(&["package", "install", &path_text(&plugin)]);
    let stdout = assert_success(&output);
    assert_eq!(
        stdout.trim(),
        format!(
            "Installed widget 0.1.0 [plugin, installed, global] from {}",
            canonical_text(&plugin)
        )
    );

    let output = sandbox.run(&["package", "list"]);
    let stdout = assert_success(&output);
    assert!(
        stdout.contains("Installed packages (catalog generation 2):"),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "hello 1.2.3 [extension, installed, project {}] from {}",
            canonical_text(&project),
            canonical_text(&extension)
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "widget 0.1.0 [plugin, installed, global] from {}",
            canonical_text(&plugin)
        )),
        "{stdout}"
    );

    let output = sandbox.run(&["package", "list", "--kind", "plugin"]);
    let stdout = assert_success(&output);
    assert!(stdout.contains("widget 0.1.0"), "{stdout}");
    assert!(!stdout.contains("hello"), "{stdout}");

    let output = sandbox.run(&["package", "verify"]);
    assert_eq!(
        assert_success(&output).trim(),
        "Verified 2 packages at catalog generation 2."
    );

    let catalog = sandbox.store().catalog().expect("read the catalog");
    assert_eq!(catalog.generation(), 2);
    let hello = catalog.get("hello").expect("the extension record");
    assert_eq!(hello.kind, PackageKind::Extension);
    assert_eq!(hello.version, "1.2.3");
    assert_eq!(hello.state, PackageState::Installed);
    assert_eq!(hello.scope, PackageScope::project(&project).expect("a project scope"));
    assert_eq!(hello.source, canonical_text(&extension));
    assert_eq!(hello.files.len(), 2);
    let widget = catalog.get("widget").expect("the plugin record");
    assert_eq!(widget.kind, PackageKind::Plugin);
    assert_eq!(widget.scope, PackageScope::Global);
    assert_eq!(widget.files.len(), 4);

    // A package command is a standalone filesystem operation: it leaves no
    // config, log, session or runtime state behind, so no provider profile,
    // update check or daemon was touched.
    assert_eq!(sandbox.home_entries(), vec!["packages"]);
    assert!(!sandbox.home.path().join("runtime").exists());
}

// ---------------------------------------------------------------------------
// Inbox
// ---------------------------------------------------------------------------
