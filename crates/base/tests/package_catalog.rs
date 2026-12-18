//! Install, replace, disable, remove, verify and collect behaviour of the
//! package catalog.
//!
//! Every test uses its own temporary horon home, so nothing here reads or
//! writes the operator's real package area. The two process tests re-invoke
//! this test binary with `--exact` under a helper variable, which is the same
//! mechanism the durable-runtime writer test uses.

use horon_agent_base::packages::{
    InstallRequest, PackageKind, PackageRecord, PackageScope, PackageState, PackageStore, VerificationReport,
    validate_package,
};
use horon_agent_platform::fs::make_owner_writable;
use horon_agent_platform::set_permissions_executable;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use tempfile::{TempDir, tempdir};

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
        (os, arch) => panic!("package_catalog needs a supported runner, got {os}/{arch}"),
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
///
/// These packages are installed, not started, so the bytes only need to be the
/// kind of file the validator requires. That keeps fixture setup independent of
/// this test binary's size.
fn write_binary(path: &Path, target: &str) {
    let bytes = if target.ends_with("-darwin") {
        mach_o(target.starts_with("aarch64-"))
    } else if target.ends_with("-gnu") {
        elf(target.starts_with("aarch64-"))
    } else {
        pe(target.starts_with("aarch64-"))
    };
    fs::write(path, bytes).expect("write the fixture executable");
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

fn write_extension(root: &Path, id: &str, version: &str) {
    fs::create_dir_all(root.join("bin")).expect("create the fixture binary directory");
    write_binary(&root.join(binary_name()), host_target());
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

fn extension_fixture(id: &str, version: &str) -> TempDir {
    let root = tempdir().expect("fixture directory");
    write_extension(root.path(), id, version);
    validate_package(root.path()).expect("the extension fixture validates");
    root
}

fn plugin_fixture(id: &str, version: &str) -> TempDir {
    let root = tempdir().expect("fixture directory");
    write_extension(&root.path().join("native"), id, version);
    fs::write(root.path().join("rule.md"), "A package rule").expect("write the fixture resource");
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
rules = ["rule.md"]
"#
        ),
    )
    .expect("write plugin.toml");
    validate_package(root.path()).expect("the plugin fixture validates");
    root
}

/// A temporary horon home plus its package store.
struct Harness {
    home: TempDir,
    store: PackageStore,
}

impl Harness {
    fn new() -> Self {
        let home = tempdir().expect("horon home");
        let store = PackageStore::for_horon_home(home.path());
        Self { home, store }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        thaw(self.store.root());
    }
}

fn install(store: &PackageStore, source: &Path, scope: PackageScope, replace: bool) -> anyhow::Result<PackageRecord> {
    let request = InstallRequest::new(source, scope);
    store.install(if replace { request.replacing() } else { request })
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A content digest of every file under `root`, keyed by relative path.
///
/// Files are hashed in 64 KiB chunks, so a comparison never holds two copies of
/// a package tree in memory even when the fixture is a real agent binary.
fn tree_digest(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, directory: &Path, files: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(directory).expect("read the fixture tree") {
            let entry = entry.expect("read the fixture tree");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let relative = path.strip_prefix(root).expect("fixture path under its root");
                let mut file = fs::File::open(&path).expect("open a fixture file");
                let mut hasher = Sha256::new();
                let mut buffer = [0u8; 64 * 1024];
                loop {
                    let read = file.read(&mut buffer).expect("read a fixture file");
                    if read == 0 {
                        break;
                    }
                    hasher.update(&buffer[..read]);
                }
                files.insert(relative.to_string_lossy().into_owned(), hex::encode(hasher.finalize()));
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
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

// ---------------------------------------------------------------------------
// Persistence and integrity
// ---------------------------------------------------------------------------

#[test]
fn installs_persist_and_verification_is_read_only() {
    let harness = Harness::new();
    let project = harness.home.path().join("project");
    fs::create_dir_all(&project).expect("create the project root");
    let extension = extension_fixture("hello", "1.2.3-beta.1");
    let plugin = plugin_fixture("greeter", "0.1.0");
    let executable = std::env::current_exe().expect("the native test binary path");
    for destination in [
        extension.path().join(binary_name()),
        plugin.path().join("native").join(binary_name()),
    ] {
        fs::copy(&executable, &destination).expect("copy the actual native executable");
        set_permissions_executable(&destination).expect("mark the native executable runnable");
    }

    let first = install(&harness.store, extension.path(), PackageScope::Global, false).expect("install the extension");
    let project_scope = PackageScope::project(&project).expect("canonicalize the project scope");
    let second = install(&harness.store, plugin.path(), project_scope.clone(), false).expect("install the plugin");

    assert_eq!(first.kind, PackageKind::Extension);
    assert_eq!(first.generation, 1);
    assert_eq!(first.state, PackageState::Installed);
    assert_eq!(
        first.source,
        extension.path().canonicalize().unwrap().to_string_lossy().into_owned()
    );
    assert!(first.scope.is_global());
    assert_eq!(first.files.len(), 2);
    assert!(first.files.windows(2).all(|pair| pair[0].path < pair[1].path));
    for file in &first.files {
        assert!(is_sha256(&file.sha256), "recorded hash is a SHA-256: {file:?}");
        let published = harness
            .store
            .store_dir()
            .join(first.digest.as_deref().unwrap())
            .join(&file.path);
        assert_eq!(fs::metadata(published).unwrap().len(), file.len);
    }
    assert_eq!(second.kind, PackageKind::Plugin);
    assert_eq!(second.generation, 2);
    assert_eq!(second.scope, project_scope);
    assert_eq!(
        second.scope.project_root(),
        Some(project.canonicalize().unwrap().as_path())
    );
    assert_eq!(second.files.len(), 4);
    assert_eq!(
        harness.store.inbox_dir(),
        harness.home.path().join("packages").join("inbox")
    );

    // A fresh store instance is a restart: nothing is read from process state.
    let reopened = PackageStore::for_horon_home(harness.home.path());
    let catalog = reopened.catalog().expect("read the reopened catalog");
    assert_eq!(catalog.generation(), 2);
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog.get("hello"), Some(&first));
    assert_eq!(catalog.get("greeter"), Some(&second));
    assert_eq!(catalog.active().count(), 2);

    let catalog_before = fs::read(harness.store.catalog_path()).expect("read installed.json");
    let tree_before = tree_digest(harness.store.root());
    let report = reopened.verify().expect("verify the published copies");
    let tree_after = tree_digest(harness.store.root());
    assert_eq!(
        report,
        VerificationReport {
            generation: 2,
            packages: 2
        }
    );
    assert_eq!(tree_before, tree_after, "verification writes nothing");
    assert_eq!(fs::read(harness.store.catalog_path()).unwrap(), catalog_before);

    let absent = PackageStore::new(harness.home.path().join("absent-packages"));
    assert_eq!(
        absent.verify().expect("verify an absent store"),
        VerificationReport {
            generation: 0,
            packages: 0
        }
    );
    assert!(!absent.root().exists(), "verification never creates the store");
}

// ---------------------------------------------------------------------------
// Cross-process behaviour
// ---------------------------------------------------------------------------
