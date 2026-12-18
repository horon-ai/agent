//! The per-workspace overlay cache: unchanged workspaces read nothing, every
//! kind of change is visible on the next call, and only changed files are read.
//!
//! The cache, process environment, and read counters are process-wide, so every
//! test here holds `lock_test_env()` then `counter_lock()` and starts from an
//! empty cache.

use super::overlay_cache;
use super::test_support;
use std::path::Path;
fn write_skill(root: &Path, scope: &str, name: &str, description: &str) {
    let dir = root.join(scope).join("skills").join(name);
    std::fs::create_dir_all(&dir).expect("create skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\nBody of {name}.\n"),
    )
    .expect("write skill");
}

/// Serialize with env/counter tests and start from a cold cache.
fn cold_cache() -> (std::sync::MutexGuard<'static, ()>, std::sync::MutexGuard<'static, ()>) {
    let env_guard = crate::storage::lock_test_env();
    let counter_guard = test_support::counter_lock();
    overlay_cache::clear_for_tests();
    (env_guard, counter_guard)
}

#[test]
fn structural_unchanged_request() {
    let _guard = cold_cache();
    let workspace = tempfile::tempdir().expect("tempdir");
    for index in 0..50 {
        write_skill(workspace.path(), ".horon", &format!("gate-{index:02}"), "Gated.");
    }

    // Process-wide counters: the gate runs this test alone with
    // `--test-threads=1`, so the deltas belong to it.
    let cold = horon_agent_perf_counters::snapshot();
    overlay_cache::overlay(Some(workspace.path()));
    let warm = horon_agent_perf_counters::snapshot();
    for _ in 0..9 {
        overlay_cache::overlay(Some(workspace.path()));
    }
    let after = horon_agent_perf_counters::snapshot();
    assert!(after.enabled, "the structural measurement needs the perf counters on");

    println!(
        "STRUCTURAL_PERF section=skill source=skill-overlay skill_warmup_file_reads={} \
         skill_unchanged_request_file_reads={} skill_unchanged_request_dir_reads={}",
        warm.skill_file_reads - cold.skill_file_reads,
        after.skill_file_reads - warm.skill_file_reads,
        after.skill_dir_reads - warm.skill_dir_reads,
    );
}
