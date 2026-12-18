//! Process tree usage through the facade, against this host's real process
//! table, plus the pure walk and parser every adapter shares.

use super::{machine_capacity, process_tree_usage};

/// Spin for 50 ms so the cumulative CPU time is clearly above zero.
fn burn() -> u64 {
    let started = std::time::Instant::now();
    let mut acc = 0u64;
    while started.elapsed() < std::time::Duration::from_millis(50) {
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
    acc
}

/// A child that lives for a few seconds and does nothing.
fn idle_child() -> std::process::Child {
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("ping");
        command.args(["-n", "6", "127.0.0.1"]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = std::process::Command::new("sleep");
        command.arg("5");
        command
    };
    command
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("spawn an idle child")
}

#[test]
fn process_usage_reads_this_process_cpu_and_resident_size() {
    std::hint::black_box(burn());
    let own = std::process::id();
    let usage = process_tree_usage(&[own]);
    let root = usage[0].as_ref().expect("this process is readable").processes[0];
    assert_eq!(root.pid, own);
    // 50 ms of spinning; a reading in raw Mach units on Apple silicon would be
    // about 40 times smaller and fail here.
    assert!(
        root.cpu_ns >= 10_000_000,
        "50 ms of spinning reads as {} ns",
        root.cpu_ns
    );
    assert!(root.rss_bytes > 0);
}

#[test]
fn process_usage_includes_a_spawned_child() {
    let mut child = idle_child();
    let usage = process_tree_usage(&[std::process::id()]);
    let pids: Vec<u32> = usage[0]
        .as_ref()
        .expect("this process is readable")
        .processes
        .iter()
        .map(|sample| sample.pid)
        .collect();
    child.kill().ok();
    child.wait().ok();
    assert!(pids.contains(&child.id()), "{pids:?} lacks the child {}", child.id());
}

#[test]
fn process_usage_reports_a_missing_pid_as_absent() {
    let own = std::process::id();
    let usage = process_tree_usage(&[u32::MAX - 1, own]);
    assert_eq!(usage.len(), 2);
    assert_eq!(usage[0], None);
    assert!(usage[1].is_some());
}

#[test]
fn process_usage_machine_capacity_names_processors_and_memory() {
    let capacity = machine_capacity();
    assert!(capacity.logical_cpus.is_some_and(|cpus| cpus >= 1));
    assert!(capacity.memory_total_bytes.is_some_and(|bytes| bytes >= 1 << 28));
}
