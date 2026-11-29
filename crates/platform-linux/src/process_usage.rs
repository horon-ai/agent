//! Process tree CPU time and resident size from `/proc`.
//!
//! One pass reads `/proc/<pid>/stat` for every process: that single line
//! carries the parent pid, the user and system ticks and the resident pages,
//! so the tree and its figures come from the same read. A Unix without
//! `/proc` (FreeBSD by default) reports every root as unmeasured instead of
//! guessing.

use std::collections::HashMap;

use horon_agent_platform_api::process_usage::{ProcStat, parse_proc_stat, ticks_to_ns, tree_members};
use horon_agent_platform_api::{MachineCapacity, ProcessSample, ProcessTreeUsage, resources};

/// A `sysconf` value, or `None` when the system does not report it.
fn sysconf(name: libc::c_int) -> Option<u64> {
    // SAFETY: `sysconf` takes a name constant and touches no caller memory.
    let value = unsafe { libc::sysconf(name) };
    match u64::try_from(value) {
        Ok(value) if value > 0 => Some(value),
        // -1 means the name is unsupported or has no limit.
        _ => None,
    }
}

/// Every readable process's stat line, keyed by pid.
fn process_table() -> Option<HashMap<u32, ProcStat>> {
    // No `/proc` (FreeBSD by default): the table is unreadable, not empty.
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return None;
    };
    let mut table = HashMap::new();
    for entry in entries.flatten() {
        // Entries that are not a pid (`self`, `meminfo`, ...) are skipped.
        let Some(Ok(pid)) = entry.file_name().to_str().map(str::parse::<u32>) else {
            continue;
        };
        // A process that exited since the listing has no stat file left.
        let Ok(line) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some(stat) = parse_proc_stat(&line) {
            table.insert(pid, stat);
        }
    }
    Some(table)
}

/// Each root and its descendants.
pub(crate) fn process_tree_usage(roots: &[u32]) -> Vec<Option<ProcessTreeUsage>> {
    let (Some(table), Some(ticks), Some(page)) =
        (process_table(), sysconf(libc::_SC_CLK_TCK), sysconf(libc::_SC_PAGESIZE))
    else {
        return vec![None; roots.len()];
    };
    let parents: Vec<(u32, u32)> = table.iter().map(|(pid, stat)| (*pid, stat.ppid)).collect();
    tree_members(roots, &parents)
        .into_iter()
        .map(|members| {
            if members.is_empty() {
                return None;
            }
            let processes = members
                .iter()
                .filter_map(|pid| {
                    let stat = table.get(pid)?;
                    Some(ProcessSample {
                        pid: *pid,
                        cpu_ns: ticks_to_ns(stat.cpu_ticks, ticks)?,
                        rss_bytes: stat.rss_pages.saturating_mul(page),
                    })
                })
                .collect();
            Some(ProcessTreeUsage { processes })
        })
        .collect()
}

/// Logical processors and installed memory.
pub(crate) fn machine_capacity() -> MachineCapacity {
    // Without a readable `/proc/meminfo` the page count still answers.
    let meminfo_mib = match std::fs::read_to_string("/proc/meminfo") {
        Ok(contents) => resources::parse_meminfo(&contents).0,
        Err(_) => None,
    };
    let memory_total_bytes = meminfo_mib.map(|mib| mib.saturating_mul(1024 * 1024)).or_else(|| {
        let pages = sysconf(libc::_SC_PHYS_PAGES)?;
        Some(pages.saturating_mul(sysconf(libc::_SC_PAGESIZE)?))
    });
    MachineCapacity {
        logical_cpus: resources::cpu_count(),
        memory_total_bytes,
    }
}
