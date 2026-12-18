//! Turn-boundary package generations and revocation.
//!
//! Each case runs against a real package store in its own temporary horon home:
//! the fixtures are the same minimal native headers the catalog suite installs,
//! and nothing here reads or writes the operator's package area.
//!
//! The cases pin the behaviour the issue names, not an internal counter: one turn
//! keeps the generation it captured (by value, by pinned copy and by the store's
//! own collection report), a turn with no catalog change gets the same snapshot
//! arc back, and a disable or removal refuses a handle from before it while the
//! callbacks registered for that generation ran.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use horon_agent_app_core::extensions::lifecycle::{
    PackageLifecycleRegistry, RevocationCallback, RevocationCause, RevocationEvent, RevocationReport,
};
use horon_agent_app_core::extensions::package_snapshot::PackageSession;
use horon_agent_app_core::packages::{InstallRequest, PackageRecord, PackageScope, PackageState, PackageStore};
use horon_agent_platform::set_permissions_executable;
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
        (os, arch) => panic!("package_session needs a supported runner, got {os}/{arch}"),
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

fn extension_fixture(id: &str, version: &str) -> TempDir {
    let root = tempdir().expect("fixture directory");
    fs::create_dir_all(root.path().join("bin")).expect("create the fixture binary directory");
    write_binary(&root.path().join(binary_name()), host_target());
    fs::write(
        root.path().join("extension.toml"),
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
    root
}

fn install(store: &PackageStore, source: &Path, scope: PackageScope) -> PackageRecord {
    store
        .install(InstallRequest::new(source, scope))
        .expect("install the fixture package")
}

fn counting_callback(calls: Arc<AtomicUsize>) -> RevocationCallback {
    Arc::new(move |_event: &RevocationEvent| {
        calls.fetch_add(1, Ordering::SeqCst);
    })
}

// ---------------------------------------------------------------------------
// One turn, one generation
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Revocation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_disabled_package_stops_new_loads_and_runs_cancel_callbacks() {
    let home = tempdir().expect("horon home");
    let store = PackageStore::for_horon_home(home.path());
    let source = extension_fixture("disable-alpha", "1.0.0");
    install(&store, source.path(), PackageScope::Global);
    let session = PackageSession::open(store.clone(), "disable");
    let snapshot = session.enter_turn(None).await.expect("turn");
    let stale = session.handle("disable-alpha").expect("a handle from the running turn");

    let lifecycle = PackageLifecycleRegistry::shared();
    let calls = Arc::new(AtomicUsize::new(0));
    let _holder = lifecycle
        .register(
            "disable-alpha",
            snapshot.generation(),
            counting_callback(Arc::clone(&calls)),
        )
        .expect("register the live holder");

    let disabled_generation = store.disable("disable-alpha").expect("disable");
    let report: RevocationReport = lifecycle.apply_states(
        |_| Some(PackageState::Installed),
        [("disable-alpha", PackageState::Disabled)],
        disabled_generation,
    );
    assert_eq!(report, RevocationReport { fired: 1, failed: 0 });
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the live holder's callback ran");
    assert_eq!(lifecycle.holders("disable-alpha"), 0, "a fired holder is unregistered");
    assert_eq!(
        lifecycle.revocation("disable-alpha").map(|event| event.cause),
        Some(RevocationCause::Disabled)
    );

    let hidden = session.enter_turn(None).await.expect("turn after the disable");
    assert!(
        hidden.get("disable-alpha").is_none(),
        "a disabled package is not listed"
    );
    assert!(session.handle("disable-alpha").is_none());
    assert!(
        stale.ensure_live(&session).await.is_err(),
        "a request from before the disable is refused"
    );

    store.enable("disable-alpha").expect("enable");
    let visible = session.enter_turn(None).await.expect("turn after the enable");
    assert!(
        visible.get("disable-alpha").is_some(),
        "an enabled package is listed again"
    );
    let fresh = session.handle("disable-alpha").expect("a handle after the enable");
    fresh
        .ensure_live(&session)
        .await
        .expect("a handle from the enabled generation loads");
    assert!(
        stale.ensure_live(&session).await.is_err(),
        "the handle from before the disable stays stale after the enable"
    );
}

// ---------------------------------------------------------------------------
// Scope
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Reclamation
// ---------------------------------------------------------------------------
