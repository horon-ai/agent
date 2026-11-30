//! Process tree usage through the facade, against this host's real process
//! table, plus the pure walk and parser every adapter shares.

use horon_agent_platform_api::process_usage::{ProcStat, TREE_PROCESS_CAP, parse_proc_stat, ticks_to_ns, tree_members};
use horon_agent_platform_api::{ProcessSample, ProcessTreeUsage};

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

#[test]
fn process_usage_tree_walks_children_breadth_first_from_each_root() {
    let table = [(1, 0), (10, 1), (11, 1), (20, 10), (30, 99), (99, 1)];
    assert_eq!(
        tree_members(&[10, 99, 1], &table),
        vec![vec![10, 20], vec![99, 30], vec![1, 10, 11, 99, 20, 30]]
    );
}

#[test]
fn process_usage_tree_reports_an_exited_root_as_empty() {
    assert_eq!(tree_members(&[42], &[(1, 0)]), vec![Vec::<u32>::new()]);
}

#[test]
fn process_usage_tree_survives_a_self_parented_row_and_a_parent_cycle() {
    // pid 0 names itself on some systems; 5 and 6 name each other after a
    // torn read of the table.
    let table = [(0, 0), (5, 6), (6, 5)];
    assert_eq!(tree_members(&[0, 5], &table), vec![vec![0], vec![5, 6]]);
}

#[test]
fn process_usage_tree_stops_at_the_cap() {
    let table: Vec<(u32, u32)> = (2..10_000).map(|pid| (pid, 1)).chain([(1, 0)]).collect();
    assert_eq!(tree_members(&[1], &table)[0].len(), TREE_PROCESS_CAP);
}

#[test]
fn process_usage_proc_stat_reads_parent_cpu_ticks_and_resident_pages() {
    let line = "4242 (cargo build) S 4000 4242 4000 0 -1 4194304 100 0 0 0 250 75 0 0 20 0 8 0 12345 \
                1000000 2048 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0";
    assert_eq!(
        parse_proc_stat(line),
        Some(ProcStat {
            ppid: 4000,
            cpu_ticks: 325,
            rss_pages: 2048,
        })
    );
}

#[test]
fn process_usage_proc_stat_counts_fields_after_a_name_with_parentheses() {
    let line = "7 (a) b (c)) R 1 7 7 0 -1 0 0 0 0 0 3 4 0 0 20 0 1 0 1 1 9 0";
    assert_eq!(
        parse_proc_stat(line).map(|stat| (stat.ppid, stat.cpu_ticks, stat.rss_pages)),
        Some((1, 7, 9))
    );
}

#[test]
fn process_usage_proc_stat_rejects_a_truncated_line() {
    assert_eq!(parse_proc_stat("12 (sh) S 1 12"), None);
    assert_eq!(parse_proc_stat("no name here"), None);
}

#[test]
fn process_usage_ticks_convert_to_nanoseconds_and_need_a_rate() {
    assert_eq!(ticks_to_ns(250, 100), Some(2_500_000_000));
    assert_eq!(ticks_to_ns(1, 0), None);
}

#[test]
fn process_usage_tree_rss_saturates_instead_of_wrapping() {
    let sample = |pid, rss_bytes| ProcessSample {
        pid,
        cpu_ns: 0,
        rss_bytes,
    };
    let usage = ProcessTreeUsage {
        processes: vec![sample(1, u64::MAX), sample(2, 5)],
    };
    assert_eq!(usage.rss_bytes(), u64::MAX);
}
