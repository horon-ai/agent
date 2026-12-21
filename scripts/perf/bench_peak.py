#!/usr/bin/env python3
"""Peak memory of a process tree, read so a short run cannot hide its peak.

A headless run of a fast agent lasts about 40 ms. Reading its resident size
every 30 ms saw one or two moments of it and reported whichever it hit: five
identical runs read 12.8 to 43 MB. This module reads, about once a millisecond,
the number the kernel already keeps for each process:

- Linux: ``VmHWM`` in ``/proc/<pid>/status``, the process's resident high-water
  mark.
- Windows: ``PeakWorkingSetSize``, through a handle opened while the process is
  alive. The handle still answers after the process has exited.
- macOS: the resident size from ``proc_pidinfo``, whose highest value is kept
  per process. The kernel offers no resident high-water mark for another live
  process, and the call takes microseconds where ``ps`` took a new process.

The peak of a tree is the largest sum, over the run, of the high-water marks of
the processes alive at that moment. A child counts from the second look at the
tree that finds it. Between ``fork`` and ``exec`` a child is a copy of its
parent and reports the parent's pages as its own, so counting it at first sight
charged an agent twice for its own memory whenever a look landed there.

The rule is the same for every tool that is compared.
"""

from __future__ import annotations

import ctypes
import os
import sys
import threading
import time

import bench_common as bc

INTERVAL_S = 0.001
TREE_INTERVAL_S = 0.005


class _LinuxReader:
    def children(self, pid: int) -> list[int]:
        found: list[int] = []
        try:
            threads = os.listdir(f"/proc/{pid}/task")
        except OSError:
            return found
        for thread in threads:
            try:
                with open(f"/proc/{pid}/task/{thread}/children", encoding="ascii") as fh:
                    found.extend(int(child) for child in fh.read().split())
            except (OSError, ValueError):
                continue
        return found

    def resident(self, pid: int) -> int | None:
        try:
            with open(f"/proc/{pid}/status", encoding="utf-8", errors="replace") as fh:
                for line in fh:
                    if line.startswith("VmHWM:"):
                        return int(line.split()[1]) * 1024
        except (OSError, ValueError, IndexError):
            return None
        return None

    def close(self) -> None:
        pass


class _MacReader:
    _PROC_PPID_ONLY = 6
    _PROC_PIDTASKINFO = 4

    class _TaskInfo(ctypes.Structure):
        _fields_ = [
            ("virtual_size", ctypes.c_uint64),
            ("resident_size", ctypes.c_uint64),
            ("times", ctypes.c_uint64 * 4),
            ("counters", ctypes.c_int32 * 12),
        ]

    def __init__(self) -> None:
        self._libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)

    def children(self, pid: int) -> list[int]:
        buffer = (ctypes.c_int32 * 1024)()
        size = self._libproc.proc_listpids(
            self._PROC_PPID_ONLY, ctypes.c_uint32(pid), buffer, ctypes.sizeof(buffer)
        )
        count = max(0, size) // ctypes.sizeof(ctypes.c_int32)
        return [child for child in buffer[:count] if child > 0]

    def resident(self, pid: int) -> int | None:
        info = self._TaskInfo()
        size = self._libproc.proc_pidinfo(
            pid, self._PROC_PIDTASKINFO, ctypes.c_uint64(0), ctypes.byref(info), ctypes.sizeof(info)
        )
        return int(info.resident_size) if size == ctypes.sizeof(info) else None

    def close(self) -> None:
        pass


class _WindowsReader:
    def __init__(self) -> None:
        self._handles: dict[int, int] = {}
        self._snapshot: dict[int, list[int]] = {}

    def refresh(self) -> None:
        self._snapshot = bc.windows_children_map()

    def children(self, pid: int) -> list[int]:
        return self._snapshot.get(pid, [])

    def resident(self, pid: int) -> int | None:
        handle = self._handles.get(pid)
        if handle is None:
            handle = bc.windows_open_process(pid)
            if handle is None:
                return None
            self._handles[pid] = handle
        return bc.windows_peak_working_set(handle)

    def close(self) -> None:
        for handle in self._handles.values():
            bc.windows_close_handle(handle)
        self._handles.clear()


def _reader():
    if bc.IS_WINDOWS:
        return _WindowsReader()
    if sys.platform == "darwin":
        return _MacReader()
    return _LinuxReader()


class PeakSampler:
    """Watches one process tree from a thread and keeps its peak."""

    def __init__(self, pid: int, reader=None):
        self.pid = pid
        self.peak_bytes = 0
        self._reader = reader if reader is not None else _reader()
        self._high: dict[int, int] = {}
        self._seen: set[int] = {pid}
        self._counted: set[int] = {pid}
        self._stopping = threading.Event()
        self._thread = threading.Thread(target=self._loop, daemon=True)

    def start(self) -> "PeakSampler":
        self._thread.start()
        return self

    def stop(self) -> int:
        self._stopping.set()
        self._thread.join(timeout=5)
        if not self._thread.is_alive():
            # Windows still answers for a process that has exited, so its own
            # high-water mark is exact however short the run was.
            self.observe()
            self._reader.close()
        return self.peak_bytes

    def look_at_tree(self) -> None:
        """Find the live tree; count a child once a second look confirms it."""
        refresh = getattr(self._reader, "refresh", None)
        if refresh is not None:
            refresh()
        found = {self.pid}
        pending = [self.pid]
        while pending:
            for child in self._reader.children(pending.pop()):
                if child not in found:
                    found.add(child)
                    pending.append(child)
        self._counted = {pid for pid in found if pid in self._seen}
        self._seen = found

    def observe(self) -> None:
        total = 0
        for pid in self._counted:
            resident = self._reader.resident(pid)
            if resident is None:
                continue
            self._high[pid] = max(self._high.get(pid, 0), resident)
            total += self._high[pid]
        self.peak_bytes = max(self.peak_bytes, total)

    def _loop(self) -> None:
        next_look = 0.0
        while not self._stopping.is_set():
            try:
                now = time.perf_counter()
                if now >= next_look:
                    self.look_at_tree()
                    next_look = now + TREE_INTERVAL_S
                self.observe()
            except Exception:  # noqa: BLE001 - a failed read must never kill a bench
                pass
            time.sleep(INTERVAL_S)
