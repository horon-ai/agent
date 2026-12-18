//! The `session_context` measurement and the tests of the two builders it
//! measures: the git lines and the GPU line of a session context.
//!
//! A session context is built when a session is created or restored. Its git
//! lines and its GPU line come from external commands, so each one is a fork
//! on the path that opens a session. The measurement runs the two builders in
//! three fixed situations and reports how many processes each one started.
//! The other tests hold the builders to the lines they produced when every
//! situation cost a fork.

use std::path::Path;
use std::process::Command;

use super::git_context::get_git_info;
use super::hardware::{gpu_summary, gpu_summary_under, lspci_display_controllers};

fn git_spawns() -> u64 {
    horon_agent_perf_counters::snapshot().session_context_git_spawns
}

fn gpu_probe_spawns() -> u64 {
    horon_agent_perf_counters::snapshot().session_context_gpu_probe_spawns
}

/// The git lines for `dir`, and the `git` processes started to produce them.
fn git_info_and_spawns(dir: &Path) -> (Option<String>, u64) {
    let before = git_spawns();
    let info = get_git_info(Some(dir));
    (info, git_spawns() - before)
}

/// Runs `git` in `dir` to build a fixture. The identity is passed on the
/// command line so a commit works on a machine that has none configured.
fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=horon", "-c", "user.email=horon@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .status();
    assert!(
        status.is_ok_and(|status| status.success()),
        "git {args:?} failed in {}",
        dir.display()
    );
}

/// A work tree on branch `trunk` that has no commit yet.
fn unborn_repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a directory for a repository");
    git(dir.path(), &["init", "--quiet"]);
    git(dir.path(), &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    dir
}

/// How many child processes a session context costs: `git` for a directory
/// outside any repository, `git` for a fresh repository, and the GPU probe on
/// a machine whose PCI device list holds no display controller.
///
/// Attempts are counted, so a machine without `lspci` still measures the fork
/// it tried. The numbers are reported, not asserted: the structural gate owns
/// the bounds. What is asserted is that each situation is the one its key
/// names, because a count taken somewhere else would read as a measurement.
/// `gpu_probe_spawns_here` and `gpu_reported` describe the machine running the
/// test (the session path caches the GPU line for the life of the process, so
/// the probe is called directly); the gate reads neither.
#[test]
fn session_context_child_processes_are_measured() {
    // The counters are process-wide; the lock keeps another test of this
    // crate from starting `git` between two readings.
    let _env = crate::storage::lock_test_env();
    assert!(
        horon_agent_perf_counters::enabled(),
        "the counters are off, so the spawns below measure nothing"
    );

    let outside = tempfile::tempdir().expect("a directory outside any repository");
    let (outside_info, outside_repo) = git_info_and_spawns(outside.path());
    assert_eq!(
        outside_info, None,
        "the temporary directory is inside a repository, so this is not the outside-repository count"
    );

    let repo = unborn_repository();
    let (repo_info, in_repo) = git_info_and_spawns(repo.path());
    assert!(
        repo_info.is_some_and(|info| info.starts_with("Git:")),
        "a fresh repository reported no git lines"
    );

    let no_display = tempfile::tempdir().expect("a PCI device list without a display controller");
    let before = gpu_probe_spawns();
    let without_display = gpu_summary_under(no_display.path(), lspci_display_controllers);
    let gpu_probe = gpu_probe_spawns() - before;
    assert_eq!(
        without_display, None,
        "a device list without a display controller reported a GPU"
    );

    let before = gpu_probe_spawns();
    let gpu = gpu_summary();
    let gpu_probe_here = gpu_probe_spawns() - before;

    println!(
        "STRUCTURAL_PERF section=session_context git_spawns_outside_repo={outside_repo} \
         git_spawns_in_repo={in_repo} gpu_probe_spawns_without_display={gpu_probe} \
         gpu_probe_spawns_here={gpu_probe_here} gpu_reported={}",
        u8::from(gpu.is_some()),
    );
}
