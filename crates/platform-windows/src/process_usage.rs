//! Process tree CPU time and working set through the Tool Help snapshot.
//!
//! `CreateToolhelp32Snapshot` lists every process with its parent id once per
//! read. Each member of a tree is then opened with the least access that
//! reports times and memory: `GetProcessTimes` gives kernel and user time in
//! 100 ns units, and `K32GetProcessMemoryInfo` gives the working set, which is
//! Windows' resident size.
//!
//! Windows reuses process ids and never re-parents an orphan, so a parent id
//! can name a process that has since exited and whose id now belongs to
//! someone else. A member that started before the root therefore cannot be
//! the root's descendant and is dropped.

use horon_agent_platform_api::process_usage::tree_members;
use horon_agent_platform_api::{MachineCapacity, ProcessMemoryFacts, ProcessSample, ProcessTreeUsage, resources};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessHandleCount, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// A `FILETIME` as one 64-bit count of 100 ns units.
fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// Every process's `(pid, parent pid)`, or `None` when no snapshot opens.
fn parent_table() -> Option<Vec<(u32, u32)>> {
    // SAFETY: a process snapshot takes no caller memory; the handle is closed
    // below on every path.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return None;
    }
    let mut table = Vec::with_capacity(256);
    // SAFETY: `PROCESSENTRY32W` is plain old data; `dwSize` is set to its size,
    // which is what the walk requires before the first call.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `snapshot` is a live process snapshot and `entry` is a correctly
    // sized, writable entry.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        table.push((entry.th32ProcessID, entry.th32ParentProcessID));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: `snapshot` is a handle this function opened and still owns.
    unsafe { CloseHandle(snapshot) };
    Some(table)
}

/// An open process handle, closed on drop.
struct Process(HANDLE);

impl Process {
    fn open(pid: u32) -> Option<Self> {
        // SAFETY: `OpenProcess` takes plain values and returns a handle or null.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        (!handle.is_null()).then_some(Self(handle))
    }

    /// Creation time and kernel plus user time, in 100 ns units.
    fn times(&self) -> Option<(u64, u64)> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the handle is open with query access and every out pointer
        // names a writable `FILETIME`.
        let ok = unsafe { GetProcessTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user) };
        (ok != 0).then(|| (ticks(created), ticks(kernel).saturating_add(ticks(user))))
    }

    /// Working set, in bytes.
    fn working_set(&self) -> Option<u64> {
        memory_counters(self.0).map(|counters| counters.WorkingSetSize as u64)
    }
}

/// What the system counts for the process behind `handle`, which has query access.
fn memory_counters(handle: HANDLE) -> Option<PROCESS_MEMORY_COUNTERS> {
    // SAFETY: `PROCESS_MEMORY_COUNTERS` is plain old data; `cb` is set to
    // its size, which the call checks.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    counters.cb = size;
    // SAFETY: the handle is open with query access and `counters` is a
    // writable struct of the size passed.
    let ok = unsafe { K32GetProcessMemoryInfo(handle, &mut counters, size) };
    (ok != 0).then_some(counters)
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `Process::open` and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// One process's figures and creation time, or `None` when it cannot be read.
fn read(pid: u32) -> Option<(u64, ProcessSample)> {
    let process = Process::open(pid)?;
    let (created, cpu_100ns) = process.times()?;
    let sample = ProcessSample {
        pid,
        cpu_ns: cpu_100ns.saturating_mul(100),
        rss_bytes: process.working_set().unwrap_or(0),
    };
    Some((created, sample))
}

/// Each root and its descendants.
pub(crate) fn process_tree_usage(roots: &[u32]) -> Vec<Option<ProcessTreeUsage>> {
    if roots.is_empty() {
        return Vec::new();
    }
    let Some(table) = parent_table() else {
        return vec![None; roots.len()];
    };
    tree_members(roots, &table)
        .into_iter()
        .map(|members| {
            let (&root, rest) = members.split_first()?;
            let (root_created, root_sample) = read(root)?;
            let mut processes = vec![root_sample];
            processes.extend(rest.iter().filter_map(|&pid| {
                let (created, sample) = read(pid)?;
                // An older process holds a reused parent id, not this tree's.
                (created >= root_created).then_some(sample)
            }));
            Some(ProcessTreeUsage { processes })
        })
        .collect()
}

/// This process's memory facts.
///
/// The number of threads is left out: only a walk over every process of the
/// machine tells it, and a turn may ask for these facts.
pub(crate) fn own_memory_facts() -> ProcessMemoryFacts {
    // SAFETY: the call returns a constant that stands for this process, has full
    // access and needs no closing.
    let own = unsafe { GetCurrentProcess() };
    let counters = memory_counters(own);
    let mut handles = 0;
    // SAFETY: `own` is valid and `handles` is writable.
    let counted = unsafe { GetProcessHandleCount(own, &mut handles) } != 0;
    ProcessMemoryFacts {
        rss_bytes: counters.map(|counters| counters.WorkingSetSize as u64),
        peak_rss_bytes: counters.map(|counters| counters.PeakWorkingSetSize as u64),
        virtual_bytes: memory_status().map(|status| status.ullTotalVirtual.saturating_sub(status.ullAvailVirtual)),
        fd_count: counted.then_some(u64::from(handles)),
        ..ProcessMemoryFacts::default()
    }
}

/// The memory of the machine and the address space of this process.
fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: `MEMORYSTATUSEX` is plain old data; `dwLength` is then set to
    // its size, which is the call's documented contract.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is a correctly sized, initialised `MEMORYSTATUSEX`.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0).then_some(status)
}

/// Logical processors and installed memory.
pub(crate) fn machine_capacity() -> MachineCapacity {
    MachineCapacity {
        logical_cpus: resources::cpu_count(),
        memory_total_bytes: memory_status()
            .map(|status| status.ullTotalPhys)
            .filter(|bytes| *bytes > 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn burn() -> u64 {
        let started = std::time::Instant::now();
        let mut acc = 0u64;
        while started.elapsed() < std::time::Duration::from_millis(50) {
            acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
        }
        acc
    }

    #[test]
    fn process_usage_reads_this_process_cpu_and_resident_size() {
        std::hint::black_box(burn());
        let own = std::process::id();
        let usage = process_tree_usage(&[own]);
        let root = usage[0].as_ref().expect("this process is readable").processes[0];
        assert_eq!(root.pid, own);
        assert!(
            root.cpu_ns >= 10_000_000,
            "50 ms of spinning reads as {} ns",
            root.cpu_ns
        );
        assert!(root.rss_bytes > 0);
    }

    #[test]
    fn own_memory_facts_follow_what_this_process_does() {
        const HANDLES: usize = 1000;
        let before = own_memory_facts();
        let open: Vec<std::fs::File> = (0..HANDLES)
            .map(|_| std::fs::File::open("NUL").expect("the null device"))
            .collect();
        let after = own_memory_facts();
        drop(open);

        // Tests beside this one open and close a few of their own.
        let opened = after.fd_count.expect("handles") - before.fd_count.expect("handles");
        assert!(opened > 900, "{HANDLES} open files read as {opened} handles");
        let resident = after.rss_bytes.expect("the working set");
        assert!(resident > 1 << 20, "{after:?}");
        assert!(after.peak_rss_bytes.expect("its peak") >= resident, "{after:?}");
        assert!(after.virtual_bytes.expect("the address space") > resident, "{after:?}");
    }

    #[test]
    fn process_usage_includes_a_spawned_child() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "6", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn ping");
        let usage = process_tree_usage(&[std::process::id()]);
        let pids: Vec<u32> = usage[0]
            .as_ref()
            .expect("readable")
            .processes
            .iter()
            .map(|s| s.pid)
            .collect();
        child.kill().ok();
        child.wait().ok();
        assert!(
            pids.contains(&child.id()),
            "{pids:?} lacks the ping child {}",
            child.id()
        );
    }

    #[test]
    fn process_usage_reports_a_missing_pid_as_absent() {
        assert_eq!(process_tree_usage(&[u32::MAX - 1]), vec![None]);
    }

    #[test]
    fn process_usage_machine_capacity_names_processors_and_memory() {
        let capacity = machine_capacity();
        assert!(capacity.logical_cpus.is_some_and(|cpus| cpus >= 1));
        assert!(capacity.memory_total_bytes.is_some_and(|bytes| bytes >= 1 << 28));
    }
}
