//! The registry measures whichever process a tool registered. These tests
//! register the test process itself: it is real, readable on every platform,
//! and its CPU time can be driven up on demand.

use std::time::Duration;

use super::*;

/// A session id no other test uses, so parallel tests never see each other.
fn session(name: &str) -> String {
    format!("session-processes-test-{name}-{}", std::process::id())
}

/// Spin for `millis` so this process's CPU time grows by about that much.
fn burn(millis: u64) {
    let started = Instant::now();
    let mut acc = 0u64;
    while started.elapsed() < Duration::from_millis(millis) {
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
    std::hint::black_box(acc);
}

#[test]
fn snapshot_lists_only_the_asking_session_s_processes() {
    let mine = session("mine");
    let other = session("other");
    let _ticket = register(
        &mine,
        std::process::id(),
        ToolProcessKind::Bash,
        "cargo build --release",
    );

    let snapshot = snapshot(&mine);
    assert_eq!(snapshot.processes.len(), 1);
    let usage = &snapshot.processes[0];
    assert_eq!(usage.kind, ToolProcessKind::Bash);
    assert_eq!(usage.label, "cargo build --release");
    assert_eq!(usage.pid, std::process::id());
    assert!(usage.process_count >= 1);
    assert!(usage.memory_bytes > 0);
    assert!(usage.cpu_percent.is_some());
    assert!(usage.memory_percent.is_some_and(|share| share > 0.0 && share <= 100.0));

    assert!(snapshot_is_empty(&other));
    assert!(has_processes(&mine));
    assert!(!has_processes(&other));
}

fn snapshot_is_empty(session_id: &str) -> bool {
    snapshot(session_id).processes.is_empty()
}

#[test]
fn dropping_the_ticket_forgets_the_process() {
    let id = session("dropped");
    let ticket = register(&id, std::process::id(), ToolProcessKind::Eval, "python kernel");
    assert_eq!(snapshot(&id).processes.len(), 1);
    drop(ticket);
    assert!(snapshot_is_empty(&id));
    assert!(!has_processes(&id));
}

#[test]
fn a_detached_ticket_keeps_counting_until_the_process_is_gone() {
    let id = session("detached");
    register(&id, std::process::id(), ToolProcessKind::Background, "adopted").detach();
    assert_eq!(snapshot(&id).processes.len(), 1, "detaching keeps the entry");
    register(&id, u32::MAX - 1, ToolProcessKind::Background, "adopted and exited").detach();
    assert_eq!(snapshot(&id).processes.len(), 1, "an exited detached root is dropped");
}

#[test]
fn a_root_that_is_not_running_is_left_out_and_forgotten() {
    let id = session("gone");
    let ticket = register(&id, u32::MAX - 1, ToolProcessKind::Background, "exited job");
    assert!(snapshot_is_empty(&id));
    assert!(!has_processes(&id), "a dead root is dropped from the registry");
    drop(ticket);
}

#[test]
fn the_second_reading_reports_cpu_used_since_the_first() {
    let id = session("interval");
    let _ticket = register(&id, std::process::id(), ToolProcessKind::Bash, "busy");
    let _ = snapshot(&id);
    // Past the reuse window, with work in between.
    burn(400);
    let share = snapshot(&id).processes[0]
        .cpu_percent
        .expect("processor count is known");
    assert!(share > 0.0, "400 ms of spinning read as {share}%");
}

#[test]
fn readings_inside_the_reuse_window_repeat_the_previous_share() {
    let id = session("reuse");
    let _ticket = register(&id, std::process::id(), ToolProcessKind::Bash, "busy");
    let first = snapshot(&id).processes[0].cpu_percent;
    let again = snapshot(&id).processes[0].cpu_percent;
    assert_eq!(first, again);
}

#[test]
fn snapshot_names_the_machine_capacity_it_measured_against() {
    let snapshot = snapshot(&session("capacity"));
    assert!(snapshot.cpu_count.is_some_and(|cpus| cpus >= 1));
    assert!(snapshot.memory_total_bytes.is_some_and(|bytes| bytes > 0));
    assert!(snapshot.unavailable.is_empty(), "{:?}", snapshot.unavailable);
}

#[test]
fn cpu_share_is_a_fraction_of_every_processor_together() {
    assert_eq!(cpu_share(1_000_000_000, Duration::from_secs(1), Some(4)), Some(25.0));
    assert_eq!(cpu_share(4_000_000_000, Duration::from_secs(1), Some(4)), Some(100.0));
    // Skew can read more than all processors at once; it is clamped.
    assert_eq!(cpu_share(9_000_000_000, Duration::from_secs(1), Some(4)), Some(100.0));
    assert_eq!(cpu_share(5, Duration::ZERO, Some(4)), Some(0.0));
    assert_eq!(cpu_share(5, Duration::from_secs(1), None), None);
    assert_eq!(cpu_share(5, Duration::from_secs(1), Some(0)), None);
}

#[test]
fn memory_share_is_a_fraction_of_installed_memory() {
    assert_eq!(memory_share(256, Some(1024)), Some(25.0));
    assert_eq!(memory_share(1, None), None);
    assert_eq!(memory_share(1, Some(0)), None);
}

#[test]
fn labels_are_one_line_and_shortened() {
    assert_eq!(short_label("cargo\n  test\t-p x"), "cargo test -p x");
    let long = "x".repeat(200);
    let short = short_label(&long);
    assert_eq!(short.chars().count(), 80);
    assert!(short.ends_with('…'));
}

#[test]
fn kinds_use_the_harness_api_names() {
    let names: Vec<&str> = [
        ToolProcessKind::Bash,
        ToolProcessKind::Background,
        ToolProcessKind::Eval,
        ToolProcessKind::Mcp,
        ToolProcessKind::Monitor,
    ]
    .into_iter()
    .map(ToolProcessKind::as_str)
    .collect();
    assert_eq!(names, ["bash", "background", "eval", "mcp", "monitor"]);
}
