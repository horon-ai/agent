#!/usr/bin/env python3
"""The interactive client of every agent, on a real terminal, by one procedure.

``bench_tui.py`` times ``horon-tui`` against itself and reads texts only that
client prints. This suite compares agents, so it uses nothing an agent words
itself. It types letters no agent prints on its own and watches for them:

ready_ms        Start of the command until a typed letter is on the screen. The
                letter is sent as soon as the client takes over the keyboard, so
                this is the wait before typing works.
first_paint_ms  Start of the command until it draws any text.
key_ms          Key press until its letter is on the screen; median and p95.
turn_ms         Enter until the model's answer is on the screen, with one tool
                call in between.
idle_cpu        Share of one CPU used while nobody types.
idle_rss_bytes, post_turn_rss_bytes
                Memory of everything the command started, before and after the
                turn. A server that detached from the client is part of it: every
                process that inherited the run's marker variable counts.

The terminal answers the questions a client asks a terminal (cursor position,
colours, device attributes) the way a common one does. Without answers a client
waits for its own timeout, and the suite would measure that.

Each agent starts as it does for a returning user: the welcome tour is done, the
folder is trusted, and one launch that is not measured has answered a prompt and
come to rest in the same home. OpenCode, for one, installs packages with its
first start and answers no key meanwhile. Everything else is its default.

Windows has no ``pty``; the report says so instead of leaving the table out.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import bench_common as bc  # noqa: E402
import bench_compare as compare  # noqa: E402
import bench_counters  # noqa: E402
import bench_standings  # noqa: E402

SUITE = "terminal"
ROWS, COLUMNS = 40, 120
MARKER = "HORON_BENCH_TERMINAL_RUN"
ANSWER = "mock-ok"
PROMPT = "ping"
READY_LIMIT_S = 60.0
KEY_LIMIT_S = 5.0
TURN_LIMIT_S = 60.0
# Letters for the first contact, then one per timed key. No agent prints them,
# so the first time one is seen is its echo, however the client redraws.
PROBES = "ЖЯЮЭЩШЧЦФБ"
KEYS = "αβγδεζηθικλμνξπρστφχ"
PAUSE_BETWEEN_KEYS_S = 0.12
# Long enough for the work a client puts off until after its first screen.
SETTLE_S = 2.0
IDLE_S = 5.0
# The first launch in a new home has settled once it used next to no CPU for
# CALM_S on end, looked at every LOOK_S.
CALM_S = 5.0
LOOK_S = 1.0
CALM_CPU = 0.2
FIRST_LAUNCH_LIMIT_S = 240.0
# How long a client and its server may take to end by themselves.
FAREWELL_S = 3.0
WINDOWS_REASON = "Windows has no pty to run a terminal client on"

ESCAPE = re.compile(
    r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[PX^_][^\x1b]*\x1b\\|[0-OQ-WYZ\\`-~]|[ -/]+[0-~])"
)
# What a client asks, and what a common terminal answers. `{}` in an answer is
# the number the question named.
QUESTIONS: tuple[tuple[re.Pattern[str], str], ...] = tuple(
    (re.compile(question), answer) for question, answer in (
        (r"\x1b\[6n", "\x1b[1;1R"),
        (r"\x1b\[5n", "\x1b[0n"),
        (r"\x1b\[0?c", "\x1b[?62;22c"),
        (r"\x1b\[>0?c", "\x1b[>0;276;0c"),
        (r"\x1b\[>0?q", "\x1bP>|bench 1.0\x1b\\"),
        (r"\x1b\]10;\?(?:\x07|\x1b\\)", "\x1b]10;rgb:d0d0/d0d0/d0d0\x1b\\"),
        (r"\x1b\]11;\?(?:\x07|\x1b\\)", "\x1b]11;rgb:1010/1010/1010\x1b\\"),
        (r"\x1b\]12;\?(?:\x07|\x1b\\)", "\x1b]12;rgb:d0d0/d0d0/d0d0\x1b\\"),
        (r"\x1b\]4;(\d+);\?(?:\x07|\x1b\\)", "\x1b]4;{};rgb:8080/8080/8080\x1b\\"),
        (r"\x1b\[\?(\d+)\$p", "\x1b[?{};2$y"),
        (r"\x1b\[14t", "\x1b[4;800;1200t"),
        (r"\x1b\[16t", "\x1b[6;20;10t"),
        (r"\x1b\[18t", f"\x1b[8;{ROWS};{COLUMNS}t"),
        (r"\x1bP\+q[^\x1b]*\x1b\\", "\x1bP0+r\x1b\\"),
    )
)


def replies(text: str) -> str:
    """The terminal's answers to the questions in ``text``, in the order asked."""
    found = [(match.start(), answer.replace("{}", "".join(match.groups())))
             for question, answer in QUESTIONS for match in question.finditer(text)]
    return "".join(answer for _start, answer in sorted(found))


def visible(text: str) -> str:
    return ESCAPE.sub("", text)


# ---------------------------------------------------------------------------
# How each agent's client is started
# ---------------------------------------------------------------------------


def launch(name: str, binary: str, mock, root: str, cwd: str) -> tuple[list[str], dict]:
    """The command and environment of one agent's interactive client."""
    base = mock.base_url or ""
    if compare.horon_kind(name):
        compare.write_horon_config(root, base)
        return [binary], {**compare.horon_env(root, binary), "HORON_AGENT_CLI_BOOTSTRAP_LOGIN": "0"}
    if name == "jcode":
        compare.write_jcode_config(root, base)
        return ([binary, "--no-update", "--no-selfdev", "--provider-profile", "mock", "--model", "mock-model"],
                compare.jcode_env(root, binary))
    if name == "claude_code":
        env = compare.claude_env(root, base)
        settings = {"hasCompletedOnboarding": True, "theme": "dark",
                    "projects": {os.path.realpath(cwd): {"hasTrustDialogAccepted": True}}}
        _write(os.path.join(env["CLAUDE_CONFIG_DIR"], ".claude.json"), json.dumps(settings))
        return [binary, "--model", "mock-model"], env
    if name == "codex":
        env = compare.codex_env(root)
        folder = json.dumps(os.path.realpath(cwd))
        _write(os.path.join(env["CODEX_HOME"], "config.toml"), f"[projects.{folder}]\ntrust_level = \"trusted\"\n")
        return [binary, *compare.codex_provider_args(base), "-m", "mock-model", "-s", "read-only",
                "-c", 'approval_policy="never"'], env
    if name == "opencode":
        return [binary, "-m", "openai/mock-model"], compare.opencode_env(root, base)
    if name == "pi":
        return ([binary, "--provider", "mock", "--model", "mock-model", "--no-mcp"], compare.pi_env(root, base))
    if name == "omp":
        env = compare.omp_env(root, base)
        _write(os.path.join(env["PI_CODING_AGENT_DIR"], "config.yml"), "startup:\n  setupWizard: false\n")
        return [binary, "--model", "mock/mock-model", "--no-lsp", "--no-title"], env
    if name == "omo":
        # Its default set has no plain shell tool for the turn's one call.
        return [binary, "--model", "mock/mock-model", "--tools", "bash,read"], compare.omo_env(root, base)
    raise ValueError(f"no terminal client is known for {name}")


def _write(path: str, text: str) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text)


# ---------------------------------------------------------------------------
# The terminal
# ---------------------------------------------------------------------------


class Terminal:
    """A client on a pty of its own, with the answers a terminal gives."""

    def __init__(self, argv: list[str], cwd: str, env: dict):
        import fcntl
        import pty
        import termios

        self._termios = termios
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLUMNS, 0, 0))
        self.run_id = uuid.uuid4().hex
        env = {**env, "TERM": "xterm-256color", "COLORTERM": "truecolor", MARKER: self.run_id}
        # A runner sets these, and a client that sees them may not draw at all.
        for name in ("CI", "NO_COLOR", "GITHUB_ACTIONS"):
            env.pop(name, None)
        self.text = ""
        self._answered = 0
        self._undecoded = b""
        self.started = time.perf_counter()
        self.process = subprocess.Popen(argv, cwd=cwd, env=env, stdin=slave, stdout=slave, stderr=slave,
                                        start_new_session=True, close_fds=True,
                                        preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
        os.close(slave)

    def takes_keys(self) -> bool:
        """Whether the client reads single keys instead of leaving lines to the system."""
        try:
            return not self._termios.tcgetattr(self.master)[3] & self._termios.ICANON
        except self._termios.error:
            return False

    def pump(self, timeout: float) -> bool:
        """Read what the client wrote, answering its questions; False once it is gone."""
        if not select.select([self.master], [], [], timeout)[0]:
            return True
        try:
            chunk = os.read(self.master, 1 << 16)
        except OSError:
            return False
        if not chunk:
            return False
        data = self._undecoded + chunk
        text = data.decode("utf-8", "ignore")
        # A letter cut in half waits for its other half.
        cut = next((size for size in (1, 2, 3) if len(data) >= size and data[-size] >= 0xC0), 0)
        self._undecoded = data[-cut:] if cut and data[-cut:].decode("utf-8", "ignore") == "" else b""
        self.text += text
        asked = self.text[self._answered:]
        answer = replies(asked)
        if answer:
            self.send(answer)
        # The start of a question may still be waiting for its end.
        tail = asked.rfind("\x1b")
        open_question = tail >= 0 and not ESCAPE.match(asked, tail)
        self._answered = len(self.text) - (len(asked) - tail if open_question else 0)
        return True

    def send(self, keys: str) -> None:
        os.write(self.master, keys.encode())

    def pids(self) -> list[int]:
        """Everything the command started: its tree, and what detached from it."""
        return sorted({*marked(self.run_id), *bc.process_forest_pids([self.process.pid])})

    def type(self, keys: str, needle: str, limit: float) -> float:
        """Milliseconds from sending ``keys`` until ``needle`` is drawn."""
        # Only what is drawn from here on is read, so a long session costs the
        # measurement nothing.
        since = len(self.text)
        started = time.perf_counter()
        self.send(keys)
        alive = True
        while time.perf_counter() - started < limit and alive:
            alive = self.pump(0.02)
            if needle in visible(self.text[since:]):
                return (time.perf_counter() - started) * 1000
        raise TimeoutError(f"{'the client ended' if not alive else 'nothing came'} before {needle!r} was shown")

    def rest(self, seconds: float) -> None:
        deadline = time.perf_counter() + seconds
        while (left := deadline - time.perf_counter()) > 0 and self.pump(min(left, 0.05)):
            pass

    def screen(self) -> str:
        """The end of what the client drew, to read why a run failed."""
        return " ".join(visible(self.text).split())[-600:]

    def close(self) -> None:
        """End everything, by request first: the next run starts in the same home."""
        for request in (signal.SIGTERM, signal.SIGKILL):
            for pid in self.pids():
                try:
                    os.kill(pid, request)
                except (ProcessLookupError, PermissionError):
                    pass
            deadline = time.perf_counter() + FAREWELL_S
            while time.perf_counter() < deadline and (self.process.poll() is None or marked(self.run_id)):
                self.rest(0.05)
        self.process.wait(timeout=10)
        os.close(self.master)


def marked(run_id: str) -> list[int]:
    """Every live process that inherited the run's marker."""
    needle = f"{MARKER}={run_id}"
    if os.path.isdir("/proc"):
        found = []
        for entry in os.listdir("/proc"):
            if not entry.isdigit():
                continue
            try:
                with open(f"/proc/{entry}/environ", "rb") as fh:
                    if needle.encode() in fh.read():
                        found.append(int(entry))
            except OSError:
                continue
        return found
    listed = subprocess.run(["ps", "-axEww", "-o", "pid=,command="], capture_output=True, text=True,
                            errors="replace", timeout=20, check=False).stdout
    return [int(line.split(None, 1)[0]) for line in listed.splitlines() if needle in line]


# ---------------------------------------------------------------------------
# One run and its row
# ---------------------------------------------------------------------------


def settle(terminal: Terminal) -> None:
    """Wait until the client reads keys and has been at rest for a while."""
    deadline = time.perf_counter() + FIRST_LAUNCH_LIMIT_S
    calm = 0.0
    while calm < CALM_S:
        if time.perf_counter() > deadline:
            raise TimeoutError("the client never came to rest")
        pids = terminal.pids()
        before, since = bench_counters.cpu_seconds(pids), time.perf_counter()
        terminal.rest(LOOK_S)
        if terminal.process.poll() is not None:
            raise RuntimeError("the client ended")
        after, watched = bench_counters.cpu_seconds(pids), time.perf_counter() - since
        busy = 0.0 if before is None or after is None else (after - before) / watched
        calm = calm + watched if busy < CALM_CPU and terminal.takes_keys() else 0.0


def first_launch(argv: list[str], cwd: str, env: dict) -> str | None:
    """Let the client do what it does only once in a home; why it could not."""
    terminal = Terminal(argv, cwd, env)
    try:
        settle(terminal)
        terminal.send(PROMPT)
        terminal.rest(0.3)
        terminal.type("\r", ANSWER, TURN_LIMIT_S)
        settle(terminal)
    except (TimeoutError, RuntimeError, OSError) as error:
        return f"{error}; the screen ended with: {terminal.screen() or 'nothing'}"
    finally:
        terminal.close()
    return None


def measure_run(argv: list[str], cwd: str, env: dict) -> dict:
    run: dict = {}
    terminal = Terminal(argv, cwd, env)
    try:
        sent = 0
        next_probe = 0.0
        while "ready_ms" not in run:
            now = time.perf_counter()
            if now - terminal.started > READY_LIMIT_S:
                raise TimeoutError("typing never showed")
            if sent < len(PROBES) and now >= next_probe and terminal.takes_keys():
                # One at a time: a client may drop what arrives while it starts.
                terminal.send(PROBES[sent])
                sent += 1
                next_probe = now + 0.5
            alive = terminal.pump(0.01)
            drawn = visible(terminal.text)
            moment = (time.perf_counter() - terminal.started) * 1000
            if drawn.strip():
                run.setdefault("first_paint_ms", moment)
            if any(probe in drawn for probe in PROBES[:sent]):
                run["ready_ms"] = moment
            elif not alive:
                raise RuntimeError("the client ended before typing worked")
        # Start-up work that the first letter overtook ends here.
        terminal.rest(SETTLE_S)

        run["key_ms"] = []
        for key in KEYS:
            run["key_ms"].append(terminal.type(key, key, KEY_LIMIT_S))
            terminal.rest(PAUSE_BETWEEN_KEYS_S)
        for _ in range(sent + len(KEYS)):
            terminal.send("\x7f")
            terminal.rest(0.02)
        terminal.rest(SETTLE_S)

        pids = terminal.pids()
        before = bench_counters.cpu_seconds(pids)
        watched = time.perf_counter()
        terminal.rest(IDLE_S)
        after = bench_counters.cpu_seconds(pids)
        if before is not None and after is not None:
            run["idle_cpu"] = max(0.0, after - before) / (time.perf_counter() - watched)
        idle = bc.process_forest_observation(terminal.pids())
        run["idle_rss_bytes"], run["processes"] = idle["rss_bytes"], idle["process_count"]

        terminal.send(PROMPT)
        terminal.rest(0.3)
        run["turn_ms"] = terminal.type("\r", ANSWER, TURN_LIMIT_S)
        terminal.rest(SETTLE_S)
        run["post_turn_rss_bytes"] = bc.process_forest_observation(terminal.pids())["rss_bytes"]
    except (TimeoutError, RuntimeError, OSError) as error:
        run["error"] = str(error)
        run["screen"] = terminal.screen()
    finally:
        terminal.close()
    return run


VALUES = ("first_paint_ms", "ready_ms", "turn_ms", "idle_cpu", "idle_rss_bytes", "post_turn_rss_bytes")


def summarize(runs: list[dict]) -> dict:
    """The medians over the runs that went through, or the reason there are none."""
    whole = [run for run in runs if not run.get("error")]
    row: dict = {name: (bc.summarize(run[name] for run in whole if run.get(name) is not None) or {}).get("median")
                 for name in VALUES}
    keys = bc.summarize(ms for run in whole for ms in run["key_ms"]) or {}
    row["key_ms"], row["key_p95_ms"] = keys.get("median"), keys.get("p95")
    failed = next((run for run in runs if run.get("error")), None)
    row["completed_runs"], row["failure"] = len(whole), None
    if failed:
        row["failure"] = f"{failed['error']}; the screen ended with: {failed.get('screen') or 'nothing'}"
    return {**row, "runs": runs}


def _percent(value: float) -> str:
    return f"{value * 100:.1f}%"


MEASUREMENTS = (
    ("Terminal: until typing works", "ready_ms", bc.fmt_ms),
    ("Terminal: key press to screen", "key_ms", bc.fmt_ms),
    ("Terminal: key press to screen, p95", "key_p95_ms", bc.fmt_ms),
    ("Terminal: one prompt to its answer", "turn_ms", bc.fmt_ms),
    ("Terminal: CPU while nobody types", "idle_cpu", _percent),
    ("Terminal: memory at rest", "idle_rss_bytes", bc.fmt_bytes),
    ("Terminal: memory after one prompt", "post_turn_rss_bytes", bc.fmt_bytes),
)


def standings(results: list[dict]) -> list[bench_standings.Row]:
    return bench_standings.rows_of(results, [
        (label, lambda result, key=key: result.get(key), fmt) for label, key, fmt in MEASUREMENTS])


def markdown(report: dict) -> str:
    lines = ["# Interactive clients (mock model)", ""]
    if report["skipped"]:
        lines += ["Skipped: " + ", ".join(f"{entry['name']} ({entry['reason']})" for entry in report["skipped"]), ""]
    results = report["results"]
    if not results:
        return "\n".join(lines)
    lines += [f"Every client runs {report['parameters']['runs']} times on a {COLUMNS}×{ROWS} terminal, in turns with "
              "the others. Memory and CPU cover everything the command started, a detached server included.", ""]
    lines += bench_standings.markdown(standings(results))
    lines += [bc.markdown_table(["Tool", "Version", "Runs", "First text", "Typing works"], [
        [result["label"], result.get("version") or "—", f"{result['completed_runs']} of {len(result['runs'])}",
         bc.fmt_ms(result.get("first_paint_ms")), bc.fmt_ms(result.get("ready_ms"))] for result in results]), ""]
    failures = [f"- {result['label']}: {compare.scenario_cell(result['failure'], 400)}"
                for result in results if result.get("failure")]
    if failures:
        lines += ["Runs that did not finish:", "", *failures, ""]
    return "\n".join(lines)


def measure(binaries: dict[str, str], runs: int) -> list[dict]:
    mock = compare.MockServer().start()
    collected: dict[str, list[dict]] = {name: [] for name in binaries}
    roots = {name: bc.short_temp_dir("hterm-") for name in binaries}
    try:
        for repeat in range(runs + 1):
            for name, binary in binaries.items():
                cwd = os.path.join(roots[name], "ws")
                os.makedirs(cwd, exist_ok=True)
                try:
                    argv, env = launch(name, binary, mock, roots[name], cwd)
                    if repeat == 0:
                        print(f"{name} first launch: {first_launch(argv, cwd, env) or 'ok'}", flush=True)
                        continue
                    collected[name].append(measure_run(argv, cwd, env))
                except Exception as error:  # noqa: BLE001 - one client's failure is that row's result
                    if repeat == 0:
                        print(f"{name} first launch: {type(error).__name__}: {error}"[:300], flush=True)
                        continue
                    collected[name].append({"error": f"{type(error).__name__}: {error}"[:300]})
                print(f"{name} run {repeat}: {collected[name][-1].get('error') or 'ok'}", flush=True)
    finally:
        mock.stop()
        for root in roots.values():
            shutil.rmtree(root, ignore_errors=True)
    results = []
    for name, binary in binaries.items():
        runner = compare.runner_class(name)
        label = name if compare.horon_kind(name) else runner.label
        results.append({"name": name, "label": label, "binary": binary, **summarize(collected[name])})
    return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bin", action="append", default=[], metavar="NAME=PATH", help="one agent's binary")
    parser.add_argument("--tools", nargs="+", default=compare.DEFAULT_TOOLS)
    parser.add_argument("--install-failures", metavar="PATH", help="failures.txt from install_competitors.sh")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--json-out")
    parser.add_argument("--markdown-out")
    args = parser.parse_args(argv)

    given = dict(entry.split("=", 1) for entry in args.bin)
    reasons = compare.read_install_failures(args.install_failures)
    names = list(dict.fromkeys([*args.tools, *(name for name in given if compare.horon_kind(name))]))
    binaries: dict[str, str] = {}
    skipped = []
    for name in names:
        binary = compare.resolve_bin(name, given.get(name), dict(os.environ))
        if binary:
            binaries[name] = binary
        else:
            skipped.append({"name": name, "reason": compare.missing_binary_reason(name, reasons)})
    if bc.IS_WINDOWS:
        binaries, skipped = {}, [{"name": "every client", "reason": WINDOWS_REASON}]

    results = measure(binaries, max(1, args.runs)) if binaries else []
    for result in results:
        result["version"] = compare.tool_version(result["binary"], dict(os.environ))
    report = {"suite": SUITE, "schema": 1, "host": bc.host_info(), "started_at": bc.utc_now_iso(),
              "parameters": {"runs": args.runs, "rows": ROWS, "columns": COLUMNS},
              "results": results, "skipped": skipped}
    text = markdown(report)
    if args.json_out:
        bc.write_json(args.json_out, report)
    if args.markdown_out:
        bc.write_markdown(args.markdown_out, text)
    print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
