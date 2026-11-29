//! The processes each session's tools started, and the share of the machine
//! each one uses.
//!
//! Every session runs inside one shared daemon, so the daemon's own CPU and
//! memory cannot be split between sessions. What can be attributed exactly is
//! a process a tool started for one session: a bash command, a background job,
//! the Python kernel, an MCP server the session owns alone, a watched command.
//! The spawn site registers it here with [`register`] and keeps the returned
//! [`ProcessTicket`] for as long as the process is the tool's; dropping the
//! ticket forgets it.
//!
//! [`snapshot`] reads the registered roots and their descendants through the
//! platform adapter and turns cumulative CPU time into a share of the machine
//! since the previous reading. Nothing is sampled in the background: a session
//! nobody asks about costs nothing beyond its registry entries.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use horon_agent_platform::process::ProcessTreeUsage;

/// Longest label a reading carries, in characters.
const LABEL_CHARS: usize = 80;

/// Two readings closer together than this reuse the earlier CPU share: two
/// clients polling the same session must not turn a sub-millisecond interval
/// into a noisy figure.
const MIN_INTERVAL: Duration = Duration::from_millis(250);

/// What started a registered process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolProcessKind {
    /// A command the bash tool waits on.
    Bash,
    /// A command handed to the background manager.
    Background,
    /// The Python kernel of the `eval` tool.
    Eval,
    /// An MCP server this session owns alone.
    Mcp,
    /// A command a monitor watches.
    Monitor,
}

impl ToolProcessKind {
    /// The name the harness API reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Background => "background",
            Self::Eval => "eval",
            Self::Mcp => "mcp",
            Self::Monitor => "monitor",
        }
    }
}

/// Keeps one process registered; dropping it forgets the process.
#[derive(Debug)]
#[must_use = "dropping the ticket forgets the process at once"]
pub struct ProcessTicket {
    id: u64,
}

impl ProcessTicket {
    /// Keep counting the process after its owner lets go of it.
    ///
    /// For a process handed to an owner that holds no ticket, such as a
    /// detached command the background manager adopts by pid: the entry stays
    /// until a reading finds the process gone.
    pub fn detach(self) {
        std::mem::forget(self);
    }
}

impl Drop for ProcessTicket {
    fn drop(&mut self) {
        registry().entries.retain(|entry| entry.id != self.id);
    }
}

/// One registered process's share of the machine, as one reading saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessUsage {
    pub kind: ToolProcessKind,
    pub label: String,
    pub pid: u32,
    /// The root plus every live descendant.
    pub process_count: u32,
    /// CPU since the previous reading, as a percentage of every logical
    /// processor together; `None` when the processor count is unknown.
    pub cpu_percent: Option<f64>,
    pub memory_bytes: u64,
    /// Resident memory as a percentage of installed memory; `None` when the
    /// installed amount is unknown.
    pub memory_percent: Option<f64>,
}

/// What a session's tool processes use, highest CPU share first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResourceSnapshot {
    pub cpu_count: Option<usize>,
    pub memory_total_bytes: Option<u64>,
    pub processes: Vec<ProcessUsage>,
    /// What could not be measured: `process_table`, `cpu_count`, `memory_total`.
    pub unavailable: Vec<&'static str>,
}

/// The previous reading of one entry.
#[derive(Debug)]
struct Reading {
    at: Instant,
    cpu_ns_by_pid: HashMap<u32, u64>,
    cpu_percent: Option<f64>,
}

#[derive(Debug)]
struct Entry {
    id: u64,
    session_id: String,
    pid: u32,
    kind: ToolProcessKind,
    label: String,
    registered: Instant,
    last: Option<Reading>,
}

#[derive(Debug, Default)]
struct Registry {
    next_id: u64,
    entries: Vec<Entry>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Count `pid` and its descendants toward `session_id` until the ticket drops.
pub fn register(session_id: &str, pid: u32, kind: ToolProcessKind, label: &str) -> ProcessTicket {
    let mut registry = registry();
    registry.next_id += 1;
    let id = registry.next_id;
    registry.entries.push(Entry {
        id,
        session_id: session_id.to_string(),
        pid,
        kind,
        label: short_label(label),
        registered: Instant::now(),
        last: None,
    });
    ProcessTicket { id }
}

/// Whether `session_id` has any registered process, without reading one.
pub fn has_processes(session_id: &str) -> bool {
    registry().entries.iter().any(|entry| entry.session_id == session_id)
}

/// Read every process registered for `session_id`.
///
/// A root that is no longer running is forgotten here, so an owner that lost
/// its ticket (a daemon task that ended abnormally) cannot leave a pid behind
/// for a later process to inherit.
pub fn snapshot(session_id: &str) -> ResourceSnapshot {
    let roots: Vec<(u64, u32)> = registry()
        .entries
        .iter()
        .filter(|entry| entry.session_id == session_id)
        .map(|entry| (entry.id, entry.pid))
        .collect();
    let capacity = horon_agent_platform::process::machine_capacity();
    let mut snapshot = ResourceSnapshot {
        cpu_count: capacity.logical_cpus,
        memory_total_bytes: capacity.memory_total_bytes,
        ..ResourceSnapshot::default()
    };
    if capacity.logical_cpus.is_none() {
        snapshot.unavailable.push("cpu_count");
    }
    if capacity.memory_total_bytes.is_none() {
        snapshot.unavailable.push("memory_total");
    }
    if roots.is_empty() {
        return snapshot;
    }

    // The platform walk can take milliseconds, so it runs without the lock.
    let pids: Vec<u32> = roots.iter().map(|(_, pid)| *pid).collect();
    let trees = horon_agent_platform::process::process_tree_usage(&pids);
    let now = Instant::now();
    let mut gone = Vec::new();
    let mut unreadable = false;
    let mut registry = registry();
    for ((id, pid), tree) in roots.into_iter().zip(trees) {
        let Some(entry) = registry.entries.iter_mut().find(|entry| entry.id == id) else {
            continue; // Its ticket dropped while the walk ran.
        };
        let Some(tree) = tree else {
            if horon_agent_platform::is_process_running(pid) {
                unreadable = true;
            } else {
                gone.push(id);
            }
            continue;
        };
        snapshot.processes.push(read(
            entry,
            &tree,
            now,
            capacity.logical_cpus,
            capacity.memory_total_bytes,
        ));
    }
    registry.entries.retain(|entry| !gone.contains(&entry.id));
    drop(registry);

    if unreadable {
        snapshot.unavailable.push("process_table");
    }
    snapshot.processes.sort_by(|a, b| {
        let cpu = |usage: &ProcessUsage| usage.cpu_percent.unwrap_or(0.0);
        cpu(b)
            .total_cmp(&cpu(a))
            .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
    });
    snapshot
}

/// One entry's reading, updating its stored sample.
fn read(
    entry: &mut Entry,
    tree: &ProcessTreeUsage,
    now: Instant,
    cpus: Option<usize>,
    memory_total: Option<u64>,
) -> ProcessUsage {
    let cpu_ns_by_pid: HashMap<u32, u64> = tree
        .processes
        .iter()
        .map(|sample| (sample.pid, sample.cpu_ns))
        .collect();
    let cpu_percent = match &entry.last {
        Some(last) if now.saturating_duration_since(last.at) < MIN_INTERVAL => last.cpu_percent,
        Some(last) => {
            // A pid absent from the previous reading started since then, so all
            // of its time falls in the interval.
            let used = cpu_ns_by_pid.iter().fold(0u64, |total, (pid, cpu_ns)| {
                let before = last.cpu_ns_by_pid.get(pid).copied().unwrap_or(0);
                total.saturating_add(cpu_ns.saturating_sub(before))
            });
            cpu_share(used, now.saturating_duration_since(last.at), cpus)
        }
        // The first reading averages over the time since the tool started it.
        None => {
            let used = cpu_ns_by_pid
                .values()
                .fold(0u64, |total, cpu_ns| total.saturating_add(*cpu_ns));
            cpu_share(used, now.saturating_duration_since(entry.registered), cpus)
        }
    };
    if entry
        .last
        .as_ref()
        .is_none_or(|last| now.saturating_duration_since(last.at) >= MIN_INTERVAL)
    {
        entry.last = Some(Reading {
            at: now,
            cpu_ns_by_pid,
            cpu_percent,
        });
    }
    let memory_bytes = tree.rss_bytes();
    ProcessUsage {
        kind: entry.kind,
        label: entry.label.clone(),
        pid: entry.pid,
        process_count: u32::try_from(tree.processes.len()).unwrap_or(u32::MAX),
        cpu_percent,
        memory_bytes,
        memory_percent: memory_share(memory_bytes, memory_total),
    }
}

/// CPU time used over an interval as a percentage of `cpus` processors.
///
/// Clamped to 0..=100: a sampling skew can make a process look busier than
/// every processor at once, which no reader can act on.
pub fn cpu_share(used_ns: u64, elapsed: Duration, cpus: Option<usize>) -> Option<f64> {
    let cpus = cpus.filter(|cpus| *cpus > 0)?;
    let available = elapsed.as_secs_f64() * 1e9 * cpus as f64;
    if available <= 0.0 {
        return Some(0.0);
    }
    Some((used_ns as f64 / available * 100.0).clamp(0.0, 100.0))
}

/// Resident bytes as a percentage of installed memory.
pub fn memory_share(bytes: u64, total: Option<u64>) -> Option<f64> {
    let total = total.filter(|total| *total > 0)?;
    Some((bytes as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// A label on one line, at most [`LABEL_CHARS`] characters.
fn short_label(label: &str) -> String {
    let words = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= LABEL_CHARS {
        return words;
    }
    let mut short: String = words.chars().take(LABEL_CHARS - 1).collect();
    short.push('…');
    short
}

#[cfg(test)]
#[path = "session_processes_tests.rs"]
mod tests;
