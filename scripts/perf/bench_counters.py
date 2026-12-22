"""Threads, open files and CPU time of process trees, as the system counts them.

An agent's own report exists for some agents and some systems only, so a table
filled from it had holes. The system answers for every process the same way:

- Linux: ``/proc/<pid>/task``, ``/proc/<pid>/fd`` and the CPU clock of the process.
- macOS: ``proc_pidinfo`` for threads and open files, ``proc_pid_rusage`` for CPU time.
- Windows: the Toolhelp snapshot for threads and ``GetProcessHandleCount`` for
  handles, which are Windows' wider notion of an open file.
"""

from __future__ import annotations

import ctypes
import os
import sys
import time

import bench_common as bc

THREADS = "thread_count"
FILES = "fd_count"

_PIDLISTFDS = 1
_PIDTASKINFO = 4
_FD_ENTRY = 8


class _TaskInfo(ctypes.Structure):
    """``struct proc_taskinfo``: six 64-bit values, then twelve 32-bit ones."""

    _fields_ = [("sizes_and_times", ctypes.c_uint64 * 6), ("counters", ctypes.c_int32 * 12)]


# `pti_threadnum` in the 32-bit part.
_THREADS_FIELD = 9


def _linux(pid: int) -> tuple[int | None, int | None]:
    try:
        return len(os.listdir(f"/proc/{pid}/task")), len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        return None, None


def _macos(pid: int) -> tuple[int | None, int | None]:
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    info = _TaskInfo()
    size = libproc.proc_pidinfo(pid, _PIDTASKINFO, ctypes.c_uint64(0), ctypes.byref(info), ctypes.sizeof(info))
    threads = int(info.counters[_THREADS_FIELD]) if size == ctypes.sizeof(info) else None
    # Without a buffer the call answers with an upper bound, so the list is read.
    room = libproc.proc_pidinfo(pid, _PIDLISTFDS, ctypes.c_uint64(0), None, 0)
    if room <= 0:
        return threads, None
    buffer = ctypes.create_string_buffer(room + 32 * _FD_ENTRY)
    used = libproc.proc_pidinfo(pid, _PIDLISTFDS, ctypes.c_uint64(0), buffer, len(buffer))
    return threads, used // _FD_ENTRY if used > 0 else None


def _windows(pid: int) -> tuple[int | None, int | None]:
    return bc.windows_thread_counts().get(pid), bc.windows_handle_count(pid)


def of_trees(roots: list[int]) -> dict:
    """Threads and open files summed over the trees, and why one is missing.

    A process that exits during the walk is left out of both sums.
    """
    read = _windows if bc.IS_WINDOWS else _macos if sys.platform == "darwin" else _linux
    pairs = [read(pid) for pid in bc.process_forest_pids(roots)]
    pairs = [(threads, files) for threads, files in pairs if threads is not None and files is not None]
    if not pairs:
        return {THREADS: None, FILES: None, "counter_error": "the system did not report threads and open files"}
    return {THREADS: sum(threads for threads, _ in pairs), FILES: sum(files for _, files in pairs)}


def cpu_seconds(pids: list[int]) -> float | None:
    """CPU time the processes have used so far; None when none of them answers.

    To the nanosecond. ``/proc/<pid>/stat`` and ``ps`` count in steps of 10 ms,
    which is more than a client at rest uses in seconds.
    """
    read = {"linux": _linux_cpu_seconds, "darwin": _mac_cpu_seconds}.get(sys.platform)
    used = [value for pid in pids if read and (value := read(pid)) is not None]
    return sum(used) if used else None


def _linux_cpu_seconds(pid: int) -> float | None:
    try:
        # The clock of all threads of a process, as clock_getcpuclockid(3) names it.
        return time.clock_gettime(~pid << 3 | 2)
    except OSError:
        return None


def _mac_cpu_seconds(pid: int) -> float | None:
    # `struct rusage_info_v0`: a UUID, then ten 64-bit values, the user and the
    # system time first. Both are in ticks of the system clock.
    usage = (ctypes.c_uint64 * 12)()
    if ctypes.CDLL("/usr/lib/libproc.dylib").proc_pid_rusage(pid, 0, ctypes.byref(usage)) != 0:
        return None
    timebase = (ctypes.c_uint32 * 2)()
    ctypes.CDLL("/usr/lib/libSystem.B.dylib").mach_timebase_info(ctypes.byref(timebase))
    return (usage[2] + usage[3]) * timebase[0] / timebase[1] / 1e9
