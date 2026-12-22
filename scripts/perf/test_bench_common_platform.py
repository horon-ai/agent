#!/usr/bin/env python3
"""Tests for the cross-platform daemon-socket helpers in bench_common.py.

On Windows the daemon listens on a named pipe whose name it derives from the
socket path (crates/platform-windows/src/ipc.rs, `path_to_pipe_name`). If the
benchmark derives a different name it can never connect, and every Windows
measurement turns into "daemon socket not ready". The cases below pin the
derivation to the Rust rules, including the ones its own tests pin.
"""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))

import bench_common as bc  # noqa: E402
import bench_peak  # noqa: E402


class FakeTree:
    """A process tree whose shape and sizes the test sets between looks."""

    def __init__(self, tree: dict[int, list[int]], sizes: dict[int, int]) -> None:
        self.tree = tree
        self.sizes = sizes

    def children(self, pid: int) -> list[int]:
        return self.tree.get(pid, [])

    def resident(self, pid: int) -> int | None:
        return self.sizes.get(pid)


class PeakOfATree(unittest.TestCase):
    def test_a_child_seen_once_is_not_added_to_its_parent(self) -> None:
        # Between fork and exec the child reports its parent's pages.
        reader = FakeTree({1: [2]}, {1: 40, 2: 40})
        sampler = bench_peak.PeakSampler(1, reader)
        sampler.look_at_tree()
        sampler.observe()
        reader.sizes[2] = 3
        sampler.look_at_tree()
        sampler.observe()
        self.assertEqual(sampler.peak_bytes, 43)

    def test_the_peak_survives_the_process_that_reached_it(self) -> None:
        reader = FakeTree({1: [2]}, {1: 10, 2: 70})
        sampler = bench_peak.PeakSampler(1, reader)
        sampler.look_at_tree()
        sampler.look_at_tree()
        sampler.observe()
        del reader.sizes[2]
        sampler.observe()
        self.assertEqual(sampler.peak_bytes, 80)

    def test_a_short_process_shows_the_memory_it_touched(self) -> None:
        size = 64 * 1024 * 1024
        # Held for a few milliseconds: far less than the 30 ms between the
        # samples this reader replaced.
        script = f"import time; data = bytearray(b'x' * {size}); time.sleep(0.005)"
        process = subprocess.Popen([sys.executable, "-c", script])
        sampler = bench_peak.PeakSampler(process.pid).start()
        process.wait(timeout=60)
        self.assertGreaterEqual(sampler.stop(), size)


class PipeName(unittest.TestCase):
    def test_case_and_separators_do_not_change_the_pipe(self) -> None:
        # Same pair as pipe_name_is_stable_and_normalizes_case_and_separators.
        a = bc.pipe_name(r"C:\Temp\horon-agent\server.sock")
        b = bc.pipe_name("c:/temp/HORON-AGENT/server.sock")
        self.assertEqual(a, b)
        self.assertTrue(a.startswith("\\\\.\\pipe\\server-"), a)
        self.assertEqual(len(a.rsplit("-", 1)[1]), 16)

    def test_empty_stem_falls_back_to_horon_agent(self) -> None:
        # Same input as pipe_name_falls_back_when_stem_is_empty.
        self.assertTrue(bc.pipe_name("...").startswith("\\\\.\\pipe\\horon-agent-"))

    def test_only_ascii_is_lowercased(self) -> None:
        # Rust uses to_ascii_lowercase, so a non-ASCII capital keeps its case.
        self.assertNotEqual(bc.pipe_name("C:/\u00c4/x.sock"), bc.pipe_name("c:/\u00e4/x.sock"))

    def test_stem_keeps_only_safe_characters_and_32_of_them(self) -> None:
        name = bc.pipe_name("C:/run/a.b c" + "x" * 40 + ".sock")
        stem = name[len("\\\\.\\pipe\\"):].rsplit("-", 1)[0]
        self.assertEqual(stem, ("abc" + "x" * 40)[:32])

    def test_main_and_debug_sockets_get_different_pipes(self) -> None:
        main = r"D:\a\_temp\hb-x\run\bench.sock"
        self.assertNotEqual(bc.pipe_name(main), bc.pipe_name(main.replace(".sock", "-debug.sock")))


class PipeBusy(unittest.TestCase):
    """A pipe between instances must be retried; a real failure must not be."""

    def test_busy_reported_by_open_is_retried(self) -> None:
        # open() on a busy pipe raises EINVAL without winerror (CI run 42352215328).
        self.assertTrue(bc._pipe_unavailable(OSError(22, "Invalid argument")))

    def test_busy_winerror_is_retried(self) -> None:
        exc = OSError(22, "busy")
        exc.winerror = bc.ERROR_PIPE_BUSY
        self.assertTrue(bc._pipe_unavailable(exc))

    def test_access_denied_is_not_retried(self) -> None:
        self.assertFalse(bc._pipe_unavailable(PermissionError(13, "Access is denied")))



@unittest.skipIf(bc.IS_WINDOWS, "Unix-socket round trip")
class EndOfAGroup(unittest.TestCase):
    def start(self, script: str) -> subprocess.Popen:
        child = subprocess.Popen(
            [sys.executable, "-c", script], stdout=subprocess.PIPE, text=True, **bc.new_group_kwargs()
        )
        self.addCleanup(child.communicate)
        self.assertEqual(child.stdout.readline(), "ready\n")
        return child

    def test_a_group_that_ended_is_not_waited_for(self) -> None:
        child = self.start("import time; print('ready', flush=True); time.sleep(60)")
        started = time.perf_counter()
        bc.terminate_pgroup(child.pid)
        self.assertLess(time.perf_counter() - started, 5)

    @unittest.skipIf(bc.IS_WINDOWS, "taskkill ends the whole tree at once")
    def test_a_member_that_ignores_the_first_signal_is_killed(self) -> None:
        stubborn = (
            "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            "print('ready', flush=True); time.sleep(60)"
        )
        child = self.start(
            f"import subprocess, sys, time; subprocess.Popen([sys.executable, '-c', {stubborn!r}]); time.sleep(60)"
        )
        bc.terminate_pgroup(child.pid, timeout=0.5)
        # The pipe ends once nobody holds it any more.
        child.communicate(timeout=10)


class UnixSocket(unittest.TestCase):
    def test_missing_socket_is_not_ready(self) -> None:
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
            self.assertFalse(bc.wait_for_socket(os.path.join(tmp, "absent.sock"), 0.2))

    def test_connect_round_trips_and_reports_eof(self) -> None:
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
            path = os.path.join(tmp, "s.sock")
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(path)
            server.listen(1)

            def echo_once() -> None:
                conn, _ = server.accept()
                with conn:
                    conn.sendall(conn.recv(64).upper())

            thread = threading.Thread(target=echo_once, daemon=True)
            thread.start()
            try:
                stream = bc.ipc_connect(path, timeout=5)
                stream.sendall(b"ping\n")
                self.assertEqual(stream.recv(64), b"PING\n")
                self.assertEqual(stream.recv(64), b"")
                stream.close()
            finally:
                thread.join(5)
                server.close()


if __name__ == "__main__":
    unittest.main()
