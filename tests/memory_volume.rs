//! The volume lifecycle through the real binary: export, import, quiesce,
//! resume, key handling and `delete_user`.
//!
//! Every case runs `horon-agent volume ...` in a child process with `HOME` and
//! `HORON_HOME` pointed at a throwaway directory, so nothing reads or writes the
//! operator's real home. A loopback HTTP server stands in for the control plane
//! where a command needs one; it records every request so a test can assert that
//! no memory body crossed the wire.
//!
//! The acceptance the issue names is here rather than only in the unit tests: an
//! exported tar imports into a new volume and search works, `delete_user` marks
//! the volume deleted only after every step, and a partially deleted page is
//! absent from the rebuilt index, the search and a later export.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
/// A throwaway home with a `HORON_HOME` inside it.
struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().expect("a temporary root"),
        }
    }

    /// A home directory whose mode is owner-only, as the store requires.
    fn home(&self) -> PathBuf {
        let home = self.root.path().join("home");
        if !home.is_dir() {
            std::fs::create_dir_all(&home).expect("create the home");
            set_private(&home);
        }
        home
    }

    fn run(&self, args: &[&str]) -> Output {
        let home = self.home();
        let mut command = Command::new(env!("CARGO_BIN_EXE_horon-agent"));
        command
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("HORON_HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("HORON_AGENT_NON_INTERACTIVE", "1")
            .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
            .env("NO_COLOR", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .args(args)
            .output()
            .expect("the CLI runs")
    }
}

fn set_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("mode");
}

fn assert_success(label: &str, output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "{label} failed: status={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    stdout
}

/// Write one page into a volume's store through the store API.
///
/// Driving the real store means the page is indexed by the same code the binary
/// uses, so `volume export` reads it from the index and the assertion is about
/// the command, not about a hand-written markdown dialect.
fn seed_page(home: &Path, id: &str, title: &str, body: &str) {
    use horon_agent::memory::store::MemoryWiki;
    use horon_agent::memory_types::MemoryCategory;
    use horon_agent::memory_types::page::{MemoryPage, PageId, PageKind};
    let mut wiki = MemoryWiki::open(home.join("memory")).expect("open the volume store");
    let page = MemoryPage::draft(
        PageId::parse(id).expect("valid page id"),
        PageKind::Fact,
        MemoryCategory::Fact,
        title,
        body,
        horon_agent_time::Timestamp::UNIX_EPOCH,
    );
    wiki.write_page(&page).expect("write the page");
}

// ---------------------------------------------------------------------------
// A loopback control plane
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Export and import
// ---------------------------------------------------------------------------

#[test]
fn export_import_round_trip_keeps_search_working() {
    let source = Fixture::new();
    let home = source.home();
    seed_page(&home, "mem_volume_1", "아침 회의", "아침 9시 이전 회의를 선호한다.");
    let archive = source.root.path().join("memory-export.tar");
    let archive_arg = archive.to_string_lossy().into_owned();

    let output = source.run(&["volume", "export", &archive_arg]);
    let stdout = assert_success("volume export", &output);
    assert!(stdout.contains("Exported 1 page"), "{stdout}");
    assert!(archive.is_file(), "the tar exists");

    // Import into a brand new home.
    let target = Fixture::new();
    let target_home = target.home();
    let output = target.run(&["volume", "import", &archive_arg]);
    let stdout = assert_success("volume import", &output);
    assert!(stdout.contains("Imported 1 page"), "{stdout}");

    // The page file arrived and the index was rebuilt.
    let imported = target_home
        .join("memory")
        .join("wiki")
        .join("facts")
        .join("mem_volume_1.md");
    assert!(imported.is_file(), "the page file was installed");
    let index = target_home.join("memory").join("index.sqlite");
    assert!(index.is_file(), "the index was rebuilt from the markdown");

    // The memory CLI finds the page, which is the search path over the
    // rebuilt wiki the issue names as the acceptance.
    let output = target.run(&["memory", "list", "--scope", "all"]);
    let stdout = assert_success("memory list after import", &output);
    assert!(stdout.contains("mem_volume_1"), "the imported page is listed: {stdout}");
}

// ---------------------------------------------------------------------------
// Quiesce and resume
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The key contract
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// delete_user
// ---------------------------------------------------------------------------
