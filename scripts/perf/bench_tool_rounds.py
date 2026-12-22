#!/usr/bin/env python3
"""Tool speed and resuming, measured the same way for every agent.

``tool_rounds`` gives each agent the 24 calls of ``mock_tool_rounds``. The time
of a call runs from the moment the model finished asking for it until the
agent's next request arrives: dispatch, the tool itself, storing the result and
building the next request. That is what a user waits for, it needs no hook
inside an agent, and it is the same clock for all of them. The first round warms
up and is left out.

``resume`` then continues that conversation in a new process and times a prompt
the model answers at once: opening a stored conversation with 24 tool calls and
adding to it.
"""

from __future__ import annotations

import os
import shutil
from collections.abc import Callable
from dataclasses import dataclass

import bench_common as bc
import mock_tool_rounds as rounds

SCENARIO = "tool_rounds"
RESUME = "resume"
# Runs of the 24 calls; with the first round left out, 15 samples a tool.
REPEATS = 3
TREE_FOLDERS = 20
TREE_FILES = 15
LABELS = {"shell": "Shell command", "read": "Read a file", "write": "Write a file", "search": "Search 300 files"}


@dataclass(frozen=True)
class Conversation:
    """How one agent starts a stored conversation, and how it goes on with it."""

    env: dict
    start: Callable[[str], list[str]]
    resume: Callable[[str], list[str]]


def prepare(cwd: str) -> str:
    """The files the calls work on; returns the folder in the form a prompt names it."""
    root = os.path.realpath(cwd).replace("\\", "/")
    os.makedirs(os.path.join(cwd, "read"), exist_ok=True)
    for number in range(rounds.ROUNDS):
        with open(rounds.read_path(root, number), "w", encoding="utf-8", newline="\n") as fh:
            fh.writelines(f"bench-read-{number}- line {line}\n" for line in range(200))
    for folder in range(TREE_FOLDERS):
        directory = os.path.join(cwd, "tree", f"d{folder}")
        os.makedirs(directory, exist_ok=True)
        for file in range(TREE_FILES):
            with open(os.path.join(directory, f"f{file}.txt"), "w", encoding="utf-8", newline="\n") as fh:
                fh.writelines(f"plain text {folder} {file} {line}\n" for line in range(80))
    for number in range(rounds.ROUNDS):
        with open(os.path.join(cwd, "tree", f"d{number}", f"hit-{number}.txt"), "w", encoding="utf-8") as fh:
            fh.write(f"needle-{number}-\n")
    return root


def _written(root: str, number: int) -> bool:
    try:
        with open(rounds.write_path(root, number), "rb") as fh:
            # Windows PowerShell writes UTF-16.
            return rounds.written_text(number).encode() in fh.read().replace(b"\0", b"")
    except OSError:
        return False


def read_calls(requests: list[dict], root: str) -> dict[str, list[dict]]:
    """Every call of a run by operation: its time, its route and whether it worked."""
    ours = [request for request in requests if request.get("plan") == "rounds"]
    calls: dict[str, list[dict]] = {operation: [] for operation in rounds.OPERATIONS}
    for asked, came in zip(ours, ours[1:]):
        call = asked.get("round_call")
        if not call or "answered_at" not in asked:
            continue
        operation, number = call["operation"], call["round"]
        worked = _written(root, number) if operation == "write" else bool(came.get("round_proved"))
        calls[operation].append({
            "round": number,
            "ms": round((came["received_at"] - asked["answered_at"]) * 1000, 3),
            "via": call["via"],
            "tool": asked.get("tool_name"),
            "worked": worked,
            "result_excerpt": None if worked else came.get("result_excerpt"),
        })
    return calls


def summarize(runs: list[dict]) -> dict:
    """One row: per operation the median of the calls that worked, or why there is none."""
    operations = {}
    for operation in rounds.OPERATIONS:
        calls = [call for run in runs for call in (run.get("calls") or {}).get(operation, []) if call["round"] > 0]
        timed = [call["ms"] for call in calls if call["worked"]]
        summary = bc.summarize(timed)
        failed = next((call for call in calls if not call["worked"]), None)
        failure = None
        if failed is not None:
            failure = f"{failed['tool']} did not do the job: {failed['result_excerpt'] or 'no result'}"
        elif summary is None:
            failure = next((run["error"] for run in runs if run.get("error")), "the agent never made the call")
        operations[operation] = {
            # A tool that failed once is not compared: its time is not the time of the work.
            "ms": summary["median"] if summary and failure is None else None,
            "summary": summary,
            "via": calls[0]["via"] if calls else None,
            "tool": calls[0]["tool"] if calls else None,
            "failure": failure,
        }
    return {"operations": operations, "runs": runs}


def measure(runners: list, results: list[dict], mock, repeats: int, timeout: float, *,
            run_once: Callable, new_root: Callable[[str, str, int], tuple[str, str]],
            roots: dict[str, tuple[str, str]], wanted: set[str]) -> None:
    """Fill ``tool_rounds`` and ``resume`` for every row, alternating the rows."""
    def attempt(argv: list[str], env: dict, cwd: str) -> tuple[dict, list[dict]]:
        before = mock.stats()["request_count"]
        run = run_once(argv, cwd, env, mock, timeout)
        return run, mock.stats()["requests"][before:]

    worked: list[list[dict]] = [[] for _ in runners]
    resumed: list[list[dict]] = [[] for _ in runners]
    last: list[tuple[Conversation, str, str] | None] = [None for _ in runners]
    for repeat in range(REPEATS if SCENARIO in wanted else 1):
        for index, runner in enumerate(runners):
            if results[index]["error"]:
                continue
            if last[index] is not None:
                # Only the newest conversation is resumed, and a home can be large.
                shutil.rmtree(last[index][2], ignore_errors=True)
                last[index] = None
            home = None
            try:
                home, cwd = new_root(roots[runner.name][0], SCENARIO, repeat)
                root = prepare(cwd)
                conversation = runner.conversation(mock, home, cwd)
                run, requests = attempt(conversation.start(rounds.prompt(root)), conversation.env, cwd)
                run["calls"] = read_calls(requests, root)
                last[index] = (conversation, cwd, home)
            except Exception as exc:  # noqa: BLE001 - one row's failure is that row's result
                run = {"ms": None, "error": str(exc)[:300], "calls": {}}
                if home is not None:
                    shutil.rmtree(home, ignore_errors=True)
            worked[index].append(run)
    if RESUME in wanted:
        for _ in range(max(1, repeats)):
            for index, runner in enumerate(runners):
                if last[index] is None:
                    continue
                conversation, cwd, _home = last[index]
                try:
                    run, requests = attempt(conversation.resume(rounds.resume_prompt()), conversation.env, cwd)
                    run["sentinel_seen"] = any(request.get("sentinel_seen") for request in requests)
                    if not run["sentinel_seen"] and not run.get("error"):
                        run["error"] = "the request did not carry the stored conversation"
                except Exception as exc:  # noqa: BLE001
                    run = {"ms": None, "peak_rss_bytes": None, "sentinel_seen": False, "error": str(exc)[:300]}
                resumed[index].append(run)
    for index, result in enumerate(results):
        if result["error"]:
            continue
        if SCENARIO in wanted:
            result[SCENARIO] = summarize(worked[index])
        if RESUME in wanted:
            result[RESUME] = summarize_resume(resumed[index]) if resumed[index] else {
                "ms": None, "failure": (worked[index][-1].get("error") if worked[index] else None) or "no conversation"}


def summarize_resume(runs: list[dict]) -> dict:
    good = [run for run in runs if run.get("sentinel_seen") and run.get("ms") is not None and not run.get("error")]
    summary = bc.summarize(run["ms"] for run in good)
    first = bc.summarize(run["request_offsets_ms"][0] for run in good if run.get("request_offsets_ms"))
    peaks = [run["peak_rss_bytes"] for run in good if run.get("peak_rss_bytes")]
    failure = next((run["error"] for run in runs if run.get("error")), None)
    return {
        "ms": summary["median"] if summary and failure is None else None,
        "summary": summary,
        "first_request_ms": first["median"] if first and failure is None else None,
        "peak_rss_bytes": max(peaks) if peaks and failure is None else None,
        "failure": failure,
        "runs": runs,
    }


def _cell(record: dict | None) -> str:
    record = record or {}
    if record.get("ms") is None:
        return "—"
    return bc.fmt_ms(record["ms"]) + (" (shell)" if record.get("via") == "shell" else "")


def markdown_section(results: list[dict]) -> list[str]:
    """The two tables, then one line for each cell that has no time."""
    lines: list[str] = []
    notes: list[str] = []
    if any(result.get(SCENARIO) for result in results):
        rows = []
        for result in results:
            operations = (result.get(SCENARIO) or {}).get("operations") or {}
            rows.append([result["label"], *(_cell(operations.get(name)) for name in rounds.OPERATIONS)])
            notes += [f"- {result['label']}, {LABELS[name].lower()}: {' '.join(str(record['failure']).split())[:200]}"
                      for name, record in operations.items() if record.get("failure")]
        lines += [
            "**Tool speed** (from the end of the model's tool call to the agent's next request, median of "
            f"{REPEATS * (rounds.ROUNDS - 1)} calls; \"(shell)\" marks an agent that has no tool of its own for the "
            "job and does it with a shell command)",
            "",
            bc.markdown_table(["Tool", *(LABELS[name] for name in rounds.OPERATIONS)], rows),
            "",
        ]
    if any(result.get(RESUME) for result in results):
        rows = []
        for result in results:
            record = result.get(RESUME) or {}
            rows.append([result["label"], _cell(record), bc.fmt_ms(record.get("first_request_ms")),
                         bc.fmt_bytes(record.get("peak_rss_bytes"))])
            if record.get("failure"):
                notes.append(f"- {result['label']}, resume: {' '.join(str(record['failure']).split())[:200]}")
        lines += [
            f"**Resuming a conversation** (a new process continues a stored conversation of {rounds.CALLS} tool "
            "calls with one prompt that needs no tool)",
            "",
            bc.markdown_table(["Tool", "Time (median)", "First request", "Peak tree RSS"], rows),
            "",
        ]
    if notes:
        lines += ["Cells without a time:", "", *notes, ""]
    return lines
