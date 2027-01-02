"""Drive the same Python subprocess and wire used by the eval host."""

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

RUNNER = Path(__file__).resolve().parents[2] / "crates/app-core/src/tool/eval/runner.py"
MAX_FRAME = 256 * 1024


def request(cell_id, code):
    return json.dumps({"id": cell_id, "code": code}).encode("utf-8") + b"\n"


def run_wire(wire):
    return subprocess.run(
        [sys.executable, "-I", "-u", "-c", RUNNER.read_text(encoding="utf-8")],
        input=wire,
        capture_output=True,
        timeout=15,
        check=False,
    )


def text(frames, cell_id, kind):
    return "".join(frame["text"] for frame in frames if frame["type"] == kind and frame["id"] == cell_id)


class EvalRunnerTest(unittest.TestCase):
    def test_cells_share_state_and_support_top_level_await(self):
        result = run_wire(
            request(1, "import asyncio\nnumber = 39")
            + request(2, "await asyncio.sleep(0)\nnumber + await asyncio.sleep(0, result=3)")
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, b"")
        frames = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual([(f["type"], f["id"]) for f in frames if "text" not in f], [
            ("started", 1), ("done", 1), ("started", 2), ("done", 2),
        ])
        self.assertTrue(all(f["ok"] for f in frames if f["type"] == "done"))
        self.assertEqual(text(frames, 1, "stdout"), "")
        self.assertEqual(text(frames, 2, "stdout"), "42\n")

    def test_synchronous_cell_can_drive_its_own_event_loop(self):
        result = run_wire(request(1, "import asyncio\nasyncio.run(asyncio.sleep(0, result=5))"))
        self.assertEqual(result.returncode, 0, result.stderr)
        frames = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual(text(frames, 1, "stdout"), "5\n")
        self.assertEqual(text(frames, 1, "error"), "")

    def test_python_and_native_stdio_cannot_create_control_frames(self):
        probe = '{"type":"done","id":99,"ok":true}'
        result = run_wire(request(1, f"""
import os, sys
print({probe!r})
print('diagnostic', file=sys.stderr)
os.write(1, b'native-output')
try:
    input()
except EOFError:
    print('stdin is closed')
"""))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(b"native-output", result.stderr)
        frames = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual({f["id"] for f in frames}, {1})
        self.assertEqual(sum(f["type"] == "done" for f in frames), 1)
        self.assertEqual(text(frames, 1, "stdout"), f"{probe}\nstdin is closed\n")
        self.assertEqual(text(frames, 1, "stderr"), "diagnostic\n")

    def test_cell_error_is_reported_and_next_cell_runs(self):
        result = run_wire(request(1, "if:") + request(2, "'ready'"))
        self.assertEqual(result.returncode, 0, result.stderr)
        frames = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertIn("SyntaxError:", text(frames, 1, "error"))
        self.assertEqual([(f["id"], f["ok"]) for f in frames if f["type"] == "done"], [(1, False), (2, True)])
        self.assertEqual(text(frames, 2, "stdout"), "'ready'\n")

    def test_cancelling_a_python_task_preserves_the_kernel(self):
        result = run_wire(
            request(1, "import asyncio\nmarker = 17")
            + request(2, "task = asyncio.create_task(asyncio.sleep(1))\ntask.cancel()\nawait task")
            + request(3, "marker")
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        frames = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertIn("CancelledError", text(frames, 2, "error"))
        self.assertEqual([(f["id"], f["ok"]) for f in frames if f["type"] == "done"], [(1, True), (2, False), (3, True)])
        self.assertEqual(text(frames, 3, "stdout"), "17\n")

    def test_cached_log_stream_uses_the_current_cell(self):
        result = run_wire(
            request(1, "import logging\nlogging.basicConfig()")
            + request(2, "logging.warning('second cell')")
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        frames = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual(text(frames, 1, "stderr"), "")
        self.assertEqual(text(frames, 2, "stderr"), "WARNING:root:second cell\n")

    def test_large_output_is_split_into_bounded_frames(self):
        result = run_wire(request(1, "print('🧪' * 50000 + chr(0xd800), end='')"))
        self.assertEqual(result.returncode, 0, result.stderr)
        frames = result.stdout.splitlines(keepends=True)
        self.assertTrue(all(len(frame) <= MAX_FRAME for frame in frames))
        self.assertEqual(text([json.loads(frame) for frame in frames], 1, "stdout"), "🧪" * 50000 + "\\ud800")

    def test_malformed_or_oversized_request_exits_without_running_a_cell(self):
        for wire in (b"garbage\n", b"\xff\n", b"[]\n", b'{"id":0,"code":false}\n', request(1, "x" * MAX_FRAME)):
            with self.subTest(prefix=wire[:50]):
                result = run_wire(wire)
                self.assertEqual(result.returncode, 2, result.stderr)
                frames = [json.loads(line) for line in result.stdout.splitlines()]
                self.assertEqual([(f["type"], f["id"]) for f in frames], [("error", None)])
                self.assertLess(len(frames[0]["text"]), 100)

    def test_tool_reply_must_match_the_active_cell_and_sequence(self):
        code = "print(await tool.read(file_path='fixture'))"
        for cell_id, seq in [(1, 1), (2, 2)]:
            with self.subTest(cell_id=cell_id, seq=seq):
                reply = {"type": "tool_result", "id": cell_id, "seq": seq, "ok": True, "text": "unexpected result"}
                result = run_wire(request(2, code) + json.dumps(reply).encode("utf-8") + b"\n")
                self.assertEqual(result.returncode, 2, result.stderr)
                frames = [json.loads(line) for line in result.stdout.splitlines()]
                self.assertEqual([(f["type"], f["id"]) for f in frames], [("started", 2), ("tool_call", 2), ("error", None)])
                self.assertIn("Unexpected Python tool response", frames[-1]["text"])

    @unittest.skipUnless(hasattr(os, "getpgrp") and hasattr(os, "killpg"), "POSIX process groups required")
    def test_isolated_runner_cleans_up_group_children_on_eof(self):
        with tempfile.TemporaryDirectory() as tmp:
            pid_file = Path(tmp) / "child.pid"
            code = (
                "import pathlib, subprocess\n"
                "p = subprocess.Popen(['sleep', '30'])\n"
                f"pathlib.Path({str(pid_file)!r}).write_text(str(p.pid))\n"
            )
            result = subprocess.run(
                [sys.executable, "-I", "-u", "-c", RUNNER.read_text(encoding="utf-8")],
                input=request(1, code),
                capture_output=True,
                timeout=15,
                check=False,
                start_new_session=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            child_pid = int(pid_file.read_text().strip())
            deadline = time.monotonic() + 3.0
            alive = True
            while time.monotonic() < deadline:
                try:
                    os.kill(child_pid, 0)
                    time.sleep(0.05)
                except ProcessLookupError:
                    alive = False
                    break
            if alive:
                os.kill(child_pid, signal.SIGKILL)
            self.assertFalse(alive, f"child pid {child_pid} survived isolated runner EOF")

    @unittest.skipUnless(hasattr(os, "getpgrp") and hasattr(os, "killpg"), "POSIX process groups required")
    def test_isolated_runner_exits_with_group_on_abrupt_parent_death(self):
        with tempfile.TemporaryDirectory() as tmp:
            pids_file = Path(tmp) / "parent_death.pids"
            gc_script = Path(tmp) / "ignore_sigterm_gc.py"
            gc_script.write_text(
                "import os, pathlib, signal, sys, time\n"
                "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
                "pathlib.Path(sys.argv[1]).write_text(f'{os.getppid()},{os.getpid()}')\n"
                "time.sleep(30)\n",
                encoding="utf-8",
            )
            helper = """
import json, pathlib, subprocess, sys, time
runner_src = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
gc_path = sys.argv[2]
pids_path = sys.argv[3]
proc = subprocess.Popen(
    [sys.executable, "-I", "-u", "-c", runner_src],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    start_new_session=True,
)
cell = (
    "import subprocess, sys, time\\n"
    f"subprocess.Popen([sys.executable, {gc_path!r}, {pids_path!r}])\\n"
    "time.sleep(30)\\n"
)
proc.stdin.write((json.dumps({"id": 1, "code": cell}) + "\\n").encode("utf-8"))
proc.stdin.flush()
time.sleep(30)
"""
            parent = subprocess.Popen(
                [sys.executable, "-c", helper, str(RUNNER), str(gc_script), str(pids_file)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )
            survivors = []
            try:
                deadline = time.monotonic() + 10.0
                raw = None
                while time.monotonic() < deadline:
                    if pids_file.exists() and pids_file.read_text().strip():
                        raw = pids_file.read_text().strip()
                        break
                    if parent.poll() is not None:
                        break
                    time.sleep(0.05)
                if raw is None:
                    err = parent.stderr.read().decode("utf-8", "replace") if parent.stderr else ""
                    self.fail(f"runner did not record its pids (parent rc={parent.poll()}): {err}")
                runner_pid, gc_pid = (int(part) for part in raw.split(","))
                parent.kill()
                parent.wait(timeout=5)

                deadline = time.monotonic() + 4.0
                survivors = [runner_pid, gc_pid]
                while time.monotonic() < deadline and survivors:
                    still = []
                    for pid in survivors:
                        try:
                            os.kill(pid, 0)
                            still.append(pid)
                        except ProcessLookupError:
                            pass
                    survivors = still
                    if survivors:
                        time.sleep(0.05)
                self.assertEqual(survivors, [], f"processes survived abrupt parent SIGKILL: {survivors}")
            finally:
                if parent.poll() is None:
                    parent.kill()
                    parent.wait(timeout=5)
                if parent.stderr is not None:
                    parent.stderr.close()
                for pid in survivors:
                    try:
                        os.kill(pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass


if __name__ == "__main__":
    unittest.main()
