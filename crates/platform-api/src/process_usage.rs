//! What a process tree costs the machine, sampled without branching on the
//! operating system in the caller.
//!
//! The adapters read each process's cumulative CPU time and resident size from
//! their own process table. This module holds the shared shapes and the two
//! pure steps every adapter needs: walking a parent table to a tree, and
//! reading one `/proc/<pid>/stat` line. Keeping them here lets the walk and the
//! parser be tested on any host, whichever adapter the build compiled.

use std::collections::{HashMap, HashSet};

/// Most processes one tree may report. A fork bomb under a tool command must
/// not turn a status read into an unbounded walk.
pub const TREE_PROCESS_CAP: usize = 4096;

/// One process's cumulative CPU time and resident size, as one read saw them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessSample {
    /// The process id.
    pub pid: u32,
    /// User plus system CPU time the process has used since it started, in
    /// nanoseconds.
    pub cpu_ns: u64,
    /// Resident set size (the working set on Windows), in bytes.
    pub rss_bytes: u64,
}

/// A process and every live descendant, read in one pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessTreeUsage {
    /// The root first, then its descendants in breadth-first order. A process
    /// that exited or could not be read between the walk and the read is left
    /// out rather than reported as zero.
    pub processes: Vec<ProcessSample>,
}

impl ProcessTreeUsage {
    /// Resident bytes summed over the tree.
    pub fn rss_bytes(&self) -> u64 {
        self.processes
            .iter()
            .fold(0u64, |total, sample| total.saturating_add(sample.rss_bytes))
    }
}

/// The fixed capacity a share of the machine is measured against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MachineCapacity {
    /// Logical processors work can be scheduled on.
    pub logical_cpus: Option<usize>,
    /// Installed physical memory, in bytes.
    pub memory_total_bytes: Option<u64>,
}

/// The members of each root's tree, from a table of `(pid, parent pid)` rows.
///
/// Each result lists its root first, then descendants breadth first, and is
/// empty when the root is not in the table: a root that already exited has no
/// tree to report. A row naming itself as its own parent (pid 0 on some
/// systems) never loops, and no tree grows past [`TREE_PROCESS_CAP`].
pub fn tree_members(roots: &[u32], table: &[(u32, u32)]) -> Vec<Vec<u32>> {
    if roots.is_empty() {
        return Vec::new();
    }
    if !table.iter().any(|(pid, _)| roots.contains(pid)) {
        return vec![Vec::new(); roots.len()];
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut known: HashSet<u32> = HashSet::with_capacity(table.len());
    for &(pid, parent) in table {
        known.insert(pid);
        if pid != parent {
            children.entry(parent).or_default().push(pid);
        }
    }
    roots
        .iter()
        .map(|&root| {
            if !known.contains(&root) {
                return Vec::new();
            }
            let mut members = vec![root];
            let mut seen: HashSet<u32> = HashSet::from([root]);
            let mut next = 0;
            while next < members.len() && members.len() < TREE_PROCESS_CAP {
                let pid = members[next];
                next += 1;
                let Some(kids) = children.get(&pid) else {
                    continue;
                };
                for &child in kids {
                    if members.len() >= TREE_PROCESS_CAP {
                        break;
                    }
                    if seen.insert(child) {
                        members.push(child);
                    }
                }
            }
            members
        })
        .collect()
}

/// The fields of one `/proc/<pid>/stat` line this module reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcStat {
    /// Parent process id (field 4).
    pub ppid: u32,
    /// User plus system time, in clock ticks (fields 14 and 15).
    pub cpu_ticks: u64,
    /// Resident set size, in pages (field 24).
    pub rss_pages: u64,
}

/// Read a `/proc/<pid>/stat` line, or `None` when it is not one.
///
/// The command name in field 2 is parenthesised and may itself contain spaces
/// and parentheses, so the fields are counted from the last `)`.
pub fn parse_proc_stat(line: &str) -> Option<ProcStat> {
    struct Fields<'a> {
        rest: std::str::SplitWhitespace<'a>,
        next_number: usize,
    }

    impl<'a> Fields<'a> {
        // A field that is missing or not a number makes the whole line unreadable.
        fn parse<T: std::str::FromStr>(&mut self, number: usize) -> Option<T> {
            let token = self.rest.nth(number - self.next_number)?;
            self.next_number = number + 1;
            match token.parse::<T>() {
                Ok(value) => Some(value),
                Err(_) => None,
            }
        }
    }

    let rest = &line[line.rfind(')')? + 1..];
    // After the name: state is field 3, so index 0 here is field 3.
    let mut fields = Fields {
        rest: rest.split_whitespace(),
        next_number: 3,
    };
    let ppid = fields.parse::<u32>(4)?;
    let cpu_ticks = fields.parse::<u64>(14)?.saturating_add(fields.parse::<u64>(15)?);
    // A kernel thread reports a resident size of zero, which is a reading.
    let rss_pages = fields.parse::<i64>(24)?;
    Some(ProcStat {
        ppid,
        cpu_ticks,
        rss_pages: u64::try_from(rss_pages).unwrap_or(0),
    })
}

/// Clock ticks converted to nanoseconds, or `None` without a tick rate.
pub fn ticks_to_ns(ticks: u64, ticks_per_second: u64) -> Option<u64> {
    if ticks_per_second == 0 {
        return None;
    }
    let nanos = u128::from(ticks) * 1_000_000_000 / u128::from(ticks_per_second);
    Some(u64::try_from(nanos).unwrap_or(u64::MAX))
}
