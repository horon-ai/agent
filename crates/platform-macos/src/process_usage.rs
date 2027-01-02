//! Process tree CPU time and resident size through `libproc`.
//!
//! `proc_listchildpids` walks the tree one parent at a time, so a read costs a
//! call per process in the tree rather than one per process on the machine.
//! `proc_pidinfo(PROC_PIDTASKINFO)` then reports each process's resident size
//! and its user and system time. Those times are in Mach absolute-time units,
//! which are nanoseconds on Intel but not on Apple silicon, so they are scaled
//! by `mach_timebase_info` before they leave this module.

use std::mem::MaybeUninit;
use std::sync::OnceLock;

use horon_agent_platform_api::process_usage::TREE_PROCESS_CAP;
use horon_agent_platform_api::{MachineCapacity, ProcessSample, ProcessTreeUsage, resources};

/// Children one `proc_listchildpids` call can return before the buffer grows.
const CHILD_BUFFER: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TimebaseInfo {
    numer: u32,
    denom: u32,
}

// `mach_timebase_info` is a stable libSystem entry point whose `libc` binding
// warns and points at the `mach2` crate instead. Declaring it here avoids a
// dependency for one call and keeps the build warning-free, as `resources.rs`
// does for `mach_host_self`.
unsafe extern "C" {
    fn mach_timebase_info(info: *mut TimebaseInfo) -> libc::c_int;
}

/// The Mach time scale as `(numer, denom)`, read once.
fn timebase() -> Option<(u64, u64)> {
    static TIMEBASE: OnceLock<Option<(u64, u64)>> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = TimebaseInfo::default();
        // SAFETY: `info` is a valid, writable `mach_timebase_info_data_t`.
        let rc = unsafe { mach_timebase_info(&mut info) };
        (rc == 0 && info.denom != 0).then(|| (u64::from(info.numer), u64::from(info.denom)))
    })
}

/// Mach absolute-time units converted to nanoseconds.
fn mach_to_ns(units: u64, (numer, denom): (u64, u64)) -> u64 {
    let nanos = u128::from(units) * u128::from(numer) / u128::from(denom);
    u64::try_from(nanos).unwrap_or(u64::MAX)
}

/// Append the direct children of `pid` onto `walked`, reusing `child_buf`.
///
/// `child_buf` enters and leaves completely zeroed: only the prefix the kernel
/// touched is cleared on each call.
fn push_children(
    pid: u32,
    child_buf: &mut Vec<libc::pid_t>,
    walked: &mut Vec<u32>,
    seen: &mut std::collections::HashSet<u32>,
    processes: &mut Vec<ProcessSample>,
    scale: (u64, u64),
) {
    let Ok(parent) = libc::pid_t::try_from(pid) else {
        return;
    };
    let mut capacity = child_buf.len();
    loop {
        let bytes = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()).unwrap_or(libc::c_int::MAX);
        // SAFETY: `child_buf` holds `capacity` zeroed pids and `bytes` is that
        // prefix's length in bytes, which is the size the call may write.
        let returned =
            unsafe { libc::proc_listchildpids(parent, child_buf.as_mut_ptr().cast::<libc::c_void>(), bytes) };
        let Ok(returned) = usize::try_from(returned) else {
            return;
        };
        // Releases disagree on whether the result counts pids or bytes; the
        // buffer started zeroed and no child has pid 0, so reading up to the
        // smaller of the two and dropping zeros is right either way.
        let filled = returned.min(capacity);
        if filled == capacity && capacity < TREE_PROCESS_CAP {
            child_buf[..filled].fill(0);
            capacity = (capacity * 4).min(TREE_PROCESS_CAP);
            child_buf.resize(capacity, 0);
            continue;
        }
        for slot in &mut child_buf[..filled] {
            let raw = std::mem::replace(slot, 0);
            // Zero is unused buffer, never a child.
            let Ok(child) = u32::try_from(raw) else {
                continue;
            };
            if child == 0 || walked.len() >= TREE_PROCESS_CAP || !seen.insert(child) {
                continue;
            }
            walked.push(child);
            // A child that exited between the listing and the read is
            // simply absent, never a zero.
            processes.extend(sample(child, scale));
        }
        break;
    }
}

/// One process's CPU time and resident size, or `None` when it cannot be read.
fn sample(pid: u32, scale: (u64, u64)) -> Option<ProcessSample> {
    // A pid beyond `c_int` cannot name a process on this kernel.
    let Ok(target) = libc::c_int::try_from(pid) else {
        return None;
    };
    let mut info = MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>();
    // SAFETY: `info` is a correctly sized, zeroed `proc_taskinfo`, and `size`
    // is exactly its size, which is what `PROC_PIDTASKINFO` requires.
    let written = unsafe {
        libc::proc_pidinfo(
            target,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast::<libc::c_void>(),
            size as libc::c_int,
        )
    };
    if written != size as libc::c_int {
        return None;
    }
    // SAFETY: `proc_pidinfo` reported that it wrote the full struct.
    let info = unsafe { info.assume_init() };
    Some(ProcessSample {
        pid,
        cpu_ns: mach_to_ns(info.pti_total_user.saturating_add(info.pti_total_system), scale),
        rss_bytes: info.pti_resident_size,
    })
}

/// Each root and its descendants.
pub(crate) fn process_tree_usage(roots: &[u32]) -> Vec<Option<ProcessTreeUsage>> {
    if roots.is_empty() {
        return Vec::new();
    }
    let Some(scale) = timebase() else {
        return vec![None; roots.len()];
    };
    let mut child_buf = vec![0 as libc::pid_t; CHILD_BUFFER];
    roots
        .iter()
        .map(|&root| {
            let root_sample = sample(root, scale)?;
            let mut processes = vec![root_sample];
            let mut walked = vec![root];
            let mut seen = std::collections::HashSet::from([root]);
            let mut next = 0;
            while next < walked.len() && walked.len() < TREE_PROCESS_CAP {
                let parent = walked[next];
                next += 1;
                push_children(parent, &mut child_buf, &mut walked, &mut seen, &mut processes, scale);
            }
            Some(ProcessTreeUsage { processes })
        })
        .collect()
}

/// Direct child process IDs currently parented by this process.
pub(crate) fn direct_child_pids() -> Vec<u32> {
    let Ok(parent) = libc::pid_t::try_from(std::process::id()) else {
        return Vec::new();
    };
    let mut capacity = CHILD_BUFFER;
    let mut child_buf = vec![0 as libc::pid_t; capacity];
    loop {
        let bytes = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()).unwrap_or(libc::c_int::MAX);
        // SAFETY: `child_buf` holds `capacity` zeroed pids and `bytes` is that
        // buffer's byte length, matching `proc_listchildpids`.
        let returned =
            unsafe { libc::proc_listchildpids(parent, child_buf.as_mut_ptr().cast::<libc::c_void>(), bytes) };
        let Ok(returned) = usize::try_from(returned) else {
            return Vec::new();
        };
        let filled = returned.min(capacity);
        if filled == capacity && capacity < TREE_PROCESS_CAP {
            child_buf[..filled].fill(0);
            capacity = (capacity * 4).min(TREE_PROCESS_CAP);
            child_buf.resize(capacity, 0);
            continue;
        }
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for &raw in &child_buf[..filled] {
            if let Ok(pid) = u32::try_from(raw)
                && pid != 0
                && seen.insert(pid)
            {
                out.push(pid);
            }
        }
        out.sort_unstable();
        return out;
    }
}

/// Logical processors and installed memory.
pub(crate) fn machine_capacity() -> MachineCapacity {
    let mut total: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `total` is a writable `u64` and `size` names its length, which
    // is the width `hw.memsize` reports.
    let rc = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut total as *mut u64).cast::<libc::c_void>(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    MachineCapacity {
        logical_cpus: resources::cpu_count(),
        memory_total_bytes: (rc == 0 && size == std::mem::size_of::<u64>() && total > 0).then_some(total),
    }
}
