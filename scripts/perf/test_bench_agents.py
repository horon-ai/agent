#!/usr/bin/env python3
"""The parts of the agent comparison that decide what a number means."""

from __future__ import annotations

import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import bench_counters  # noqa: E402
import bench_standings  # noqa: E402
import bench_terminal  # noqa: E402
import bench_tool_rounds  # noqa: E402
import mock_llm_server  # noqa: E402
import mock_tool_rounds as rounds  # noqa: E402

PROMPT = rounds.prompt("/work")
SHELL = ("bash", "command")


def offered(name: str, *required: str, **props) -> rounds.Offered:
    return rounds.Offered(name, props, list(required))


class ToolRounds(unittest.TestCase):
    def test_the_agents_own_tool_gets_the_arguments_its_schema_names(self) -> None:
        tools = [
            offered("bash", "command", "description", command={"type": "string"}, description={"type": "string"}),
            offered("Read", "filePath", filePath={"type": "string"}),
            offered("agentgrep", "mode", "intent", mode={"enum": ["find", "grep"]}, query={}, path={},
                    intent={"type": "string"}),
        ]
        read = rounds.next_call(1, PROMPT, tools, SHELL)
        self.assertEqual((read.tool, read.arguments, read.via),
                         ("Read", {"filePath": "/work/read/file-0.txt"}, "tool"))
        search = rounds.next_call(7, PROMPT, tools, SHELL)
        self.assertEqual(search.arguments, {"query": "needle-1-", "path": "/work/tree", "mode": "grep",
                                            "intent": "bench"})
        shell = rounds.next_call(4, PROMPT, tools, SHELL)
        self.assertEqual(shell.arguments, {"command": 'echo bench-"shell"-1-', "description": "bench"})

    def test_a_strict_schema_leaves_what_it_does_not_need_null(self) -> None:
        strict = offered("bash", "command", "timeout", "mode", command={"type": "string"},
                         timeout={"type": ["integer", "null"]}, mode={"type": ["string"]})
        shell = rounds.next_call(0, PROMPT, [strict], SHELL)
        self.assertEqual(shell.arguments, {"command": 'echo bench-"shell"-0-', "timeout": None, "mode": "bench"})

    def test_a_tool_that_asks_for_cmd_syntax_gets_it(self) -> None:
        tool = rounds.Offered("bash", {"command": {}}, ["command"], cmd=True)
        shell = rounds.next_call(0, PROMPT, [tool], SHELL)
        self.assertEqual(shell.arguments, {"command": "echo bench-^shell-0-"})

    def test_an_agent_without_the_tool_does_the_job_in_its_shell(self) -> None:
        write = rounds.next_call(2, PROMPT, [offered("bash", "command", command={})], SHELL)
        self.assertEqual((write.tool, write.via), ("bash", "shell"))
        self.assertEqual(write.arguments, {"command": "echo bench-write-0- > '/work/written-0.txt'"})

    def test_the_work_ends_after_the_last_round(self) -> None:
        tools = [offered("bash", "command", command={})]
        self.assertIsNotNone(rounds.next_call(23, PROMPT, tools, SHELL))
        self.assertIsNone(rounds.next_call(24, PROMPT, tools, SHELL))

    def test_no_proof_stands_in_the_call_it_proves(self) -> None:
        # An agent that repeats a refused command must not pass for one that ran it.
        for tools in ([], [offered("read", path={}), offered("grep", pattern={}, path={})]):
            for step in range(rounds.CALLS):
                call = rounds.next_call(step, PROMPT, tools, SHELL)
                proof = rounds.proof(call.operation, call.round)
                if proof:
                    self.assertNotIn(proof, str(call.arguments))

    def test_a_resumed_conversation_is_told_by_its_newest_prompt(self) -> None:
        body = {"messages": [{"role": "user", "content": PROMPT}, {"role": "assistant", "content": "mock-ok"},
                             {"role": "user", "content": rounds.resume_prompt()}]}
        newest = mock_llm_server.user_turn_text("openai-chat", body)
        self.assertEqual(mock_llm_server._plan_name(body, newest), "resume")
        self.assertEqual(mock_llm_server._plan_name({"messages": body["messages"][:1]}, PROMPT), "rounds")


class ToolSpeed(unittest.TestCase):
    @staticmethod
    def _request(call: tuple[str, int] | None, received: float, answered: float, proved=None) -> dict:
        return {"plan": "rounds", "received_at": received, "answered_at": answered, "round_proved": proved,
                "tool_name": "bash", "result_excerpt": "Permission denied",
                "round_call": call and {"operation": call[0], "round": call[1], "via": "tool"}}

    def test_a_call_lasts_from_the_answer_to_the_next_request(self) -> None:
        requests = [self._request(("shell", 1), 10.0, 10.5), self._request(("read", 1), 10.51, 11.0, True),
                    {"plan": "ls", "received_at": 11.001}, self._request(None, 11.02, 11.03, True)]
        calls = bench_tool_rounds.read_calls(requests, "/work")
        self.assertEqual([(call["ms"], call["worked"]) for call in calls["shell"]], [(10.0, True)])
        self.assertEqual([(call["ms"], call["worked"]) for call in calls["read"]], [(20.0, True)])

    def test_a_write_counts_only_when_the_file_is_there(self) -> None:
        requests = [self._request(("write", 1), 1.0, 1.0), self._request(None, 1.004, 1.1)]
        with tempfile.TemporaryDirectory() as folder:
            self.assertFalse(bench_tool_rounds.read_calls(requests, folder)["write"][0]["worked"])
            Path(rounds.write_path(folder, 1)).write_text("bench-write-1-\n", encoding="utf-16")
            self.assertTrue(bench_tool_rounds.read_calls(requests, folder)["write"][0]["worked"])

    def test_a_tool_that_failed_once_has_no_time(self) -> None:
        def call(number: int, ms: float, worked: bool = True) -> dict:
            return {"round": number, "ms": ms, "via": "tool", "tool": "bash", "worked": worked,
                    "result_excerpt": None if worked else "Permission denied"}

        good = [call(0, 900.0), call(1, 4.0), call(2, 6.0), call(3, 5.0)]
        operations = bench_tool_rounds.summarize([{"calls": {"shell": good}}])["operations"]
        self.assertEqual(operations["shell"]["ms"], 5.0, "the first round only warms up")
        self.assertIn("never made the call", operations["search"]["failure"])
        operations = bench_tool_rounds.summarize([{"calls": {"shell": [*good, call(4, 1.0, False)]}}])["operations"]
        self.assertIsNone(operations["shell"]["ms"])
        self.assertIn("Permission denied", operations["shell"]["failure"])


class Standings(unittest.TestCase):
    RESULTS = [
        {"name": "horon", "label": "horon", "oneshot": {"ms": 30.0, "peak_rss_bytes": 50.0}},
        {"name": "horon-base", "label": "horon-base", "oneshot": {"ms": 10.0}},
        {"name": "jcode", "label": "jcode", "oneshot": {"ms": 20.0, "peak_rss_bytes": 50.0}},
        {"name": "pi", "label": "pi", "oneshot": {"ms": 5.0, "tool_roundtrip": False}},
    ]

    def test_an_agent_without_a_value_is_neither_beaten_nor_ahead(self) -> None:
        rows = {row.label: row for row in bench_standings.compare_rows(self.RESULTS)}
        time = rows["One prompt, start to answer"]
        self.assertEqual(bench_standings.place(time), (2, 2), "pi's call failed and the second build is no rival")
        self.assertEqual(bench_standings.place(rows["One prompt, peak memory"]), (1, 2), "a tie shares the place")
        self.assertIsNone(bench_standings.place(time, "pi"))

    def test_a_request_is_weighed_with_its_tools(self) -> None:
        requests = [{"body_bytes": 2_700, "tool_count": 0}, {"body_bytes": 86_000, "tool_count": 10}]
        results = [{"name": "opencode", "label": "OpenCode", "tool_rounds": {"runs": [{"request_bytes": requests}]}}]
        [row] = bench_standings.compare_rows(results)
        self.assertEqual(row.values, [("opencode", "OpenCode", 86_000)], "the short one asks for a title")

    def test_the_table_marks_the_best_value(self) -> None:
        text = "\n".join(bench_standings.markdown(bench_standings.compare_rows(self.RESULTS)))
        self.assertIn("horon is first in 1 of 2 cells", text)
        self.assertIn("| One prompt, start to answer | 30.0 ms | **20.0 ms** | — | 2 of 2 |", text)

    def test_a_cell_without_a_rival_is_not_won(self) -> None:
        alone = [{"name": "horon", "label": "horon", "oneshot": {"ms": 30.0}}, {"name": "jcode", "label": "jcode"}]
        text = "\n".join(bench_standings.markdown(bench_standings.compare_rows(alone)))
        self.assertIn("horon is first in 0 of 0 cells", text)
        self.assertIn("| One prompt, start to answer | 30.0 ms | — | — |", text)


# Takes over the keyboard, asks what the terminal is and waits for the answer
# before it draws, echoes what is typed, and answers a prompt.
CLIENT = r"""
import os, subprocess, sys, tty
tty.setraw(0)
os.write(1, b"\x1b[c")
reply = b""
while not reply.endswith(b"c"):
    reply += os.read(0, 1)
helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], start_new_session=True)
os.write(1, b"\x1b[2Jwelcome\r\n")
while True:
    typed = os.read(0, 64)
    os.write(1, b"\x1b[1mmock\x1b[0m-ok" if typed == b"\r" else typed)
"""


# Works for a second in a home it does not know and takes no key meanwhile. It
# notes every start, and ends when it is asked to.
NEWCOMER = r"""
import os, signal, sys, time, tty
tty.setraw(0)
def note(word):
    with open(os.environ["NOTES"], "a") as notes:
        notes.write(word + "\n")
def leave(*_):
    note("left")
    sys.exit(0)
signal.signal(signal.SIGTERM, leave)
if not os.path.exists("installed"):
    end = time.process_time() + 1
    while time.process_time() < end:
        pass
    open("installed", "w").close()
    note("installed")
os.write(1, b"welcome\r\n")
while True:
    typed = os.read(0, 64)
    os.write(1, b"mock-ok" if typed == b"\r" else typed)
"""


@unittest.skipIf(os.name == "nt", "there is no pty on Windows")
class TerminalRun(unittest.TestCase):
    def test_what_an_agent_does_once_is_done_before_the_first_run(self) -> None:
        short = {"SETTLE_S": 0.1, "IDLE_S": 0.1, "KEYS": "αβγ", "PAUSE_BETWEEN_KEYS_S": 0.01, "CALM_S": 0.3,
                 "LOOK_S": 0.1}
        with tempfile.TemporaryDirectory() as folder:
            notes = os.path.join(folder, "notes")

            def launch(_name, _binary, _mock, _root, _cwd):
                return [sys.executable, "-c", NEWCOMER], {**os.environ, "NOTES": notes}

            with mock.patch.multiple(bench_terminal, launch=launch, **short), \
                    contextlib.redirect_stdout(io.StringIO()):
                [row] = bench_terminal.measure({"jcode": "jcode"}, 2)
            with open(notes, encoding="utf-8") as fh:
                told = fh.read().split()
        self.assertEqual(row["completed_runs"], 2, row["failure"])
        self.assertLess(row["ready_ms"], 900, "the installation is not part of a run")
        self.assertEqual(told, ["installed", "left", "left", "left"])

    def test_a_client_is_measured_from_its_start_to_its_answer(self) -> None:
        short = {"SETTLE_S": 0.1, "IDLE_S": 0.2, "KEYS": "αβγ", "PAUSE_BETWEEN_KEYS_S": 0.01}
        with tempfile.TemporaryDirectory() as folder, mock.patch.multiple(bench_terminal, **short):
            run = bench_terminal.measure_run([sys.executable, "-c", CLIENT], folder, dict(os.environ))
        self.assertIsNone(run.get("error"), run.get("screen"))
        self.assertLessEqual(run["first_paint_ms"], run["ready_ms"])
        self.assertEqual(len(run["key_ms"]), 3)
        self.assertGreater(run["turn_ms"], 0)
        self.assertGreaterEqual(run["processes"], 2, "the helper that detached belongs to the client")

    def test_a_client_that_ends_leaves_its_last_words(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            run = bench_terminal.measure_run([sys.executable, "-c", "print('no such model')"], folder,
                                             dict(os.environ))
        self.assertIn("ended", run["error"])
        self.assertIn("no such model", run["screen"])

    def test_questions_are_answered_in_the_order_asked(self) -> None:
        asked = "\x1b]11;?\x07text\x1b[?2026$p\x1b]4;7;?\x07\x1b[6n"
        self.assertEqual(bench_terminal.replies(asked),
                         "\x1b]11;rgb:1010/1010/1010\x1b\\\x1b[?2026;2$y"
                         "\x1b]4;7;rgb:8080/8080/8080\x1b\\\x1b[1;1R")


@unittest.skipIf(os.name == "nt", "the test opens a file of its own process")
class Counters(unittest.TestCase):
    def test_an_open_file_is_counted(self) -> None:
        before = bench_counters.of_trees([os.getpid()])
        self.assertGreaterEqual(before["thread_count"], 1)
        with open(os.devnull, encoding="ascii"):
            after = bench_counters.of_trees([os.getpid()])
        self.assertEqual(after["fd_count"], before["fd_count"] + 1)

    def test_a_process_that_works_for_two_milliseconds_did_not_rest(self) -> None:
        work = ("import sys, time\n"
                "for _ in sys.stdin:\n"
                "    end = time.process_time() + 0.002\n"
                "    while time.process_time() < end: pass\n"
                "    print(flush=True)\n")
        with subprocess.Popen([sys.executable, "-c", work], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True) as worker:
            def turn() -> float:
                worker.stdin.write("\n")
                worker.stdin.flush()
                worker.stdout.readline()
                return bench_counters.cpu_seconds([worker.pid])

            used = turn()
            for _ in range(5):
                used, before = turn(), used
                self.assertGreaterEqual(used - before, 0.002)
                self.assertLess(used - before, 0.02)
            worker.stdin.close()


if __name__ == "__main__":
    unittest.main()
