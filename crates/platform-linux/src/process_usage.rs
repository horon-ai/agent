//! Process tree CPU time and resident size from `/proc`.
//!
//! When `/proc/<pid>/task/<tid>/children` is available, a read walks only the
//! requested roots and their descendants; when it is absent or refused by
//! permissions, one pass over `/proc` builds the parent table instead. A Unix
//! without `/proc` (FreeBSD by default) reports every root as unmeasured
//! instead of guessing.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::Path;
use std::sync::OnceLock;

use horon_agent_platform_api::process_usage::{ProcStat, TREE_PROCESS_CAP, parse_proc_stat, ticks_to_ns, tree_members};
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

fn clock_ticks() -> Option<u64> {
    static TICKS: OnceLock<Option<u64>> = OnceLock::new();
    *TICKS.get_or_init(|| sysconf(libc::_SC_CLK_TCK))
}

fn page_size() -> Option<u64> {
    static PAGE: OnceLock<Option<u64>> = OnceLock::new();
    *PAGE.get_or_init(|| sysconf(libc::_SC_PAGESIZE))
}

fn has_proc_children() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let path = format!("/proc/self/task/{}/children", std::process::id());
        std::fs::File::open(path).is_ok()
    })
}

fn read_proc_stat(path: &Path, buf: &mut [u8; 1024]) -> io::Result<Option<ProcStat>> {
    let mut file = std::fs::File::open(path)?;
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    let Ok(line) = std::str::from_utf8(&buf[..filled]) else {
        return Ok(None);
    };
    Ok(parse_proc_stat(line))
}

fn sample_from_stat(pid: u32, stat: ProcStat, ticks: u64, page: u64) -> Option<ProcessSample> {
    Some(ProcessSample {
        pid,
        cpu_ns: ticks_to_ns(stat.cpu_ticks, ticks)?,
        rss_bytes: stat.rss_pages.saturating_mul(page),
    })
}

/// Walk each root and its descendants through `/proc/<pid>/task/*/children`.
/// Returns `None` when `PermissionDenied` requires falling back to `/proc`.
fn tree_usage_from_children(roots: &[u32], ticks: u64, page: u64) -> Option<Vec<Option<ProcessTreeUsage>>> {
    let mut stat_buf = [0u8; 1024];
    let mut children_buf = String::new();
    let mut out = Vec::with_capacity(roots.len());
    for &root in roots {
        let root_stat = match read_proc_stat(Path::new(&format!("/proc/{root}/stat")), &mut stat_buf) {
            Ok(Some(stat)) => stat,
            Ok(None) => {
                out.push(None);
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return None,
            Err(_) => {
                out.push(None);
                continue;
            }
        };
        let Some(root_sample) = sample_from_stat(root, root_stat, ticks, page) else {
            out.push(None);
            continue;
        };
        let mut processes = vec![root_sample];
        let mut walked = vec![root];
        let mut seen = HashSet::from([root]);
        let mut next = 0;
        while next < walked.len() && walked.len() < TREE_PROCESS_CAP {
            let parent = walked[next];
            next += 1;
            let tasks = match std::fs::read_dir(format!("/proc/{parent}/task")) {
                Ok(tasks) => tasks,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return None,
                Err(_) => continue,
            };
            for task in tasks {
                let Ok(task) = task else {
                    continue;
                };
                children_buf.clear();
                let read_result = std::fs::File::open(task.path().join("children"))
                    .and_then(|mut file| file.read_to_string(&mut children_buf));
                match read_result {
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return None,
                    Err(_) => continue,
                }
                for token in children_buf.split_whitespace() {
                    if walked.len() >= TREE_PROCESS_CAP {
                        break;
                    }
                    let Ok(child) = token.parse::<u32>() else {
                        continue;
                    };
                    if !seen.insert(child) {
                        continue;
                    }
                    walked.push(child);
                    match read_proc_stat(Path::new(&format!("/proc/{child}/stat")), &mut stat_buf) {
                        Ok(Some(stat)) => processes.extend(sample_from_stat(child, stat, ticks, page)),
                        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return None,
                        Ok(None) | Err(_) => {}
                    }
                }
                if walked.len() >= TREE_PROCESS_CAP {
                    break;
                }
            }
        }
        out.push(Some(ProcessTreeUsage { processes }));
    }
    Some(out)
}

/// Every readable process's stat line, keyed by pid.
fn process_table() -> Option<HashMap<u32, ProcStat>> {
    // No `/proc` (FreeBSD by default): the table is unreadable, not empty.
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return None;
    };
    let mut table = HashMap::new();
    let mut stat_buf = [0u8; 1024];
    for entry in entries.flatten() {
        // Entries that are not a pid (`self`, `meminfo`, ...) are skipped.
        let Some(Ok(pid)) = entry.file_name().to_str().map(str::parse::<u32>) else {
            continue;
        };
        // A process that exited since the listing has no stat file left.
        if let Ok(Some(stat)) = read_proc_stat(&entry.path().join("stat"), &mut stat_buf) {
            table.insert(pid, stat);
        }
    }
    Some(table)
}

/// Each root and its descendants.
pub(crate) fn process_tree_usage(roots: &[u32]) -> Vec<Option<ProcessTreeUsage>> {
    if roots.is_empty() {
        return Vec::new();
    }
    let (Some(ticks), Some(page)) = (clock_ticks(), page_size()) else {
        return vec![None; roots.len()];
    };
    if has_proc_children()
        && let Some(trees) = tree_usage_from_children(roots, ticks, page)
    {
        return trees;
    }
    let Some(table) = process_table() else {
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
                    sample_from_stat(*pid, *stat, ticks, page)
                })
                .collect();
            Some(ProcessTreeUsage { processes })
        })
        .collect()
}

/// Direct child process IDs currently parented by this process.
pub(crate) fn direct_child_pids() -> Vec<u32> {
    let self_pid = std::process::id();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if has_proc_children()
        && let Ok(tasks) = std::fs::read_dir(format!("/proc/{self_pid}/task"))
    {
        let mut buf = String::new();
        let mut readable = true;
        for task in tasks.flatten() {
            buf.clear();
            match std::fs::File::open(task.path().join("children")).and_then(|mut file| file.read_to_string(&mut buf)) {
                Ok(_) => {
                    for token in buf.split_whitespace() {
                        if let Ok(pid) = token.parse::<u32>()
                            && pid != 0
                            && seen.insert(pid)
                        {
                            out.push(pid);
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    readable = false;
                    break;
                }
                Err(_) => continue,
            }
        }
        if readable {
            out.sort_unstable();
            return out;
        }
        seen.clear();
        out.clear();
    }
    let Some(table) = process_table() else {
        return Vec::new();
    };
    for (pid, stat) in table {
        if stat.ppid == self_pid && pid != 0 && seen.insert(pid) {
            out.push(pid);
        }
    }
    out.sort_unstable();
    out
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
        Some(pages.saturating_mul(page_size()?))
    });
    MachineCapacity {
        logical_cpus: resources::cpu_count(),
        memory_total_bytes,
    }
}
