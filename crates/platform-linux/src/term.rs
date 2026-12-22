//! Linux stdin-state detection.
//!
//! The answer comes from `/proc`, so it is exact where that interface exists and
//! `Unknown` where it does not: a script reading fd 0 is recognised by the
//! syscall it is blocked in, and a wrapper chain by walking the descendant tree
//! while requiring every hop to share the parent's stdin.

use horon_agent_platform_api::StdinState;

/// Whether `pid` itself is blocked reading standard input.
pub(crate) fn stdin_state(pid: u32) -> StdinState {
    check_inner(pid, false)
}

fn check_inner(pid: u32, strict: bool) -> StdinState {
    // `/proc/PID/syscall` is the exact answer: it names the syscall and the file
    // descriptor it is blocked on.
    if let Ok(call) = std::fs::read_to_string(format!("/proc/{}/syscall", pid))
        && let Some(descriptor) = read_descriptor(&call)
    {
        // A reader may work on a duplicate of its stdin, as the coreutils of
        // Ubuntu 26.04 do. A shell that waits for `$(...)` reads another pipe.
        return if descriptor == 0 || same_file(pid, descriptor) {
            StdinState::Reading
        } else {
            StdinState::NotReading
        };
    }

    // `wchan` needs no special permission but is less exact, so it only counts
    // when fd 0 is a pipe or a terminal. For descendants the caller additionally
    // verifies the child shares the parent's stdin before using strict mode.
    if let Ok(wchan) = std::fs::read_to_string(format!("/proc/{}/wchan", pid)) {
        let waits_for_input = matches!(
            wchan.trim(),
            // Linux 6.15 renamed the function a pipe is read with.
            "n_tty_read"
                | "wait_woken"
                | "pipe_read"
                | "anon_pipe_read"
                | "pipe_wait_readable"
                | "unix_stream_read_generic"
        );
        return if waits_for_input && stdin_is_pipe_or_pty(pid) {
            StdinState::Reading
        } else {
            StdinState::NotReading
        };
    }

    if strict {
        StdinState::NotReading
    } else {
        StdinState::Unknown
    }
}

/// The descriptor a thread is blocked reading, from the line
/// `/proc/PID/syscall` holds: the number of the call and its arguments.
#[cfg(target_os = "linux")]
fn read_descriptor(call: &str) -> Option<u32> {
    let mut fields = call.split_whitespace();
    let is_read = fields.next()?.parse() == Ok(libc::SYS_read);
    let Ok(descriptor) = u32::from_str_radix(fields.next()?.strip_prefix("0x")?, 16) else {
        return None;
    };
    is_read.then_some(descriptor)
}

/// Non-Linux systems do not expose `/proc/PID/syscall` in the Linux format.
#[cfg(not(target_os = "linux"))]
fn read_descriptor(_call: &str) -> Option<u32> {
    None
}

/// Whether `descriptor` of `pid` is the file its stdin is.
fn same_file(pid: u32, descriptor: u32) -> bool {
    let opened = |descriptor| std::fs::read_link(format!("/proc/{pid}/fd/{descriptor}"));
    matches!((opened(0), opened(descriptor)), (Ok(stdin), Ok(other)) if stdin == other)
}

fn stdin_is_pipe_or_pty(pid: u32) -> bool {
    if let Ok(link) = std::fs::read_link(format!("/proc/{}/fd/0", pid)) {
        let path = link.to_string_lossy();
        return path.contains("pipe") || path.contains("pts") || path.contains("ptmx");
    }
    false
}

/// Whether `pid` or a descendant sharing its stdin is blocked reading it.
pub(crate) fn process_tree_stdin_state(pid: u32) -> StdinState {
    let result = stdin_state(pid);
    if result == StdinState::Reading {
        return result;
    }

    // Walk the descendant tree (children, grandchildren, ...) so wrapper chains
    // like `sh -> wrapper -> reader` are detected even when the intermediate
    // process is not itself reading stdin. At each hop we keep the same
    // same-stdin gate: a descendant only counts if it shares fd 0 with `pid`, so
    // unrelated background processes reading their own stdin do not produce a
    // false positive.
    let parent_stdin_link = match std::fs::read_link(format!("/proc/{}/fd/0", pid)) {
        Ok(path) => Some(path.to_string_lossy().to_string()),
        Err(_) => None,
    };

    // Bound the traversal so a pathological tree cannot turn this
    // few-hundred-ms poll into an expensive scan, and guard against cycles.
    const MAX_DEPTH: usize = 32;
    const MAX_VISITED: usize = 512;
    let mut visited: std::collections::HashSet<u32> = std::collections::HashSet::new();
    visited.insert(pid);
    let mut queue: std::collections::VecDeque<(u32, usize)> =
        direct_children(pid).into_iter().map(|child| (child, 1usize)).collect();

    while let Some((child_pid, depth)) = queue.pop_front() {
        if !visited.insert(child_pid) || visited.len() > MAX_VISITED {
            continue;
        }

        if let Some(parent_link) = &parent_stdin_link {
            let child_link = match std::fs::read_link(format!("/proc/{}/fd/0", child_pid)) {
                Ok(path) => Some(path.to_string_lossy().to_string()),
                Err(_) => None,
            };
            if child_link.as_deref() != Some(parent_link) {
                continue;
            }
        }

        if check_inner(child_pid, true) == StdinState::Reading {
            return StdinState::Reading;
        }

        if depth < MAX_DEPTH {
            for grandchild in direct_children(child_pid) {
                queue.push_back((grandchild, depth + 1));
            }
        }
    }

    result
}

/// The direct child PIDs of `pid`.
///
/// `/proc/<pid>/task/<tid>/children` lists only the immediate children of each
/// thread, which avoids scanning every process in `/proc` and reading all of
/// their status files. Every thread is consulted because the kernel tracks
/// children per thread.
pub(crate) fn direct_children(pid: u32) -> Vec<u32> {
    let mut children = Vec::new();
    // Distinguish "the interface works and this process has no children" (the
    // common leaf case) from "the interface is unavailable". Falling back to the
    // whole-`/proc` scan on a merely empty result reintroduced the per-poll scan
    // this function exists to avoid: every polled childless process triggered a
    // scan of every PID's status file on each stdin poll.
    let mut children_interface_readable = false;
    if let Ok(threads) = std::fs::read_dir(format!("/proc/{}/task", pid)) {
        for thread in threads.flatten() {
            let tid = thread.file_name();
            let Some(tid) = tid.to_str() else { continue };
            if let Ok(list) = std::fs::read_to_string(format!("/proc/{}/task/{}/children", pid, tid)) {
                children_interface_readable = true;
                for child in list.split_whitespace() {
                    if let Ok(child_pid) = child.parse::<u32>() {
                        children.push(child_pid);
                    }
                }
            }
        }
    }

    if children_interface_readable {
        return children;
    }

    // Kernels built without CONFIG_PROC_CHILDREN get the original `/proc` scan.
    children_via_proc_scan(pid)
}

fn children_via_proc_scan(pid: u32) -> Vec<u32> {
    let mut children = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string()
                && let Ok(child_pid) = name.parse::<u32>()
                && let Ok(status) = std::fs::read_to_string(format!("/proc/{}/status", child_pid))
            {
                for line in status.lines() {
                    if let Some(ppid_str) = line.strip_prefix("PPid:\t")
                        && matches!(ppid_str.trim().parse::<u32>(), Ok(found) if found == pid)
                    {
                        children.push(child_pid);
                        break;
                    }
                }
            }
        }
    }
    children
}

pub use crate::unix_term::{
    Pty, detached_shell_command, passes_scratch_dir_to_shell, pty_supported, shell_env_overrides, shell_is_posix,
};

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    use super::{StdinState, process_tree_stdin_state, read_descriptor};

    /// A shell on a pipe nobody writes to, half a second after its start.
    fn waiting(script: &str) -> Child {
        let child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("sh starts");
        std::thread::sleep(Duration::from_millis(500));
        child
    }

    fn state(script: &str) -> StdinState {
        let mut child = waiting(script);
        let state = process_tree_stdin_state(child.id());
        // The end of its input ends what waits for it.
        drop(child.stdin.take());
        child.kill().expect("the shell is stopped");
        child.wait().expect("the shell ends");
        state
    }

    #[test]
    fn a_program_that_reads_a_duplicate_of_its_stdin_waits_for_input() {
        assert_eq!(state("read -r line"), StdinState::Reading);
        // Opening the descriptor again gives the reader a number of its own.
        assert_eq!(state("cat /dev/fd/0; true"), StdinState::Reading);
        assert_eq!(state("head -n1; true"), StdinState::Reading);
    }

    #[test]
    fn a_shell_that_waits_for_another_program_does_not_wait_for_input() {
        assert_eq!(state("line=$(sleep 2 < /dev/null)"), StdinState::NotReading);
        assert_eq!(state("sleep 2 < /dev/null; true"), StdinState::NotReading);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_read_names_a_descriptor() {
        let line = |call: libc::c_long, first: &str| format!("{call} {first} 0x7ffd 0x2000 0x0");
        assert_eq!(read_descriptor(&line(libc::SYS_read, "0x3")), Some(3));
        assert_eq!(read_descriptor(&line(libc::SYS_wait4, "0xffffffffffffffff")), None);
        assert_eq!(read_descriptor(&line(libc::SYS_clock_nanosleep, "0x0")), None);
        assert_eq!(read_descriptor("running"), None);
    }
}
