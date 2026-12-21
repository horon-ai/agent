#!/usr/bin/env python3
"""Unsaved one-shot: the same turn with every tool told to keep no session.

The plain ``oneshot`` row runs each tool the way the harness always has, and
those ways differ: pi, omp and omo already pass ``--no-session`` there, while
horon, Codex and Claude Code store the conversation. That is fine for time, but
it compares the flushes of a stored conversation with those of none. This row
asks every tool that has such a mode to store nothing, so the flush counts of
like runs stand beside each other. The plain row stays the headline.

A tool without a documented switch is recorded as skipped.
"""

from __future__ import annotations

import bench_common as bc
import bench_core_oneshot as bco

SCENARIO = "oneshot_unsaved"
HEADERS = [
    "Tool", "Time (median)", "Min–max", "vs horon", "Peak tree RSS", "vs horon",
    "Via", "Tool round-trip", "Note", "fsync calls",
]


def with_flag(argv: list[str], flag: str) -> list[str]:
    """``argv`` with ``flag`` set just before the prompt, once."""
    return list(argv) if flag in argv else [*argv[:-1], flag, argv[-1]]


def measure(
    runners: list, results: list[dict], roots: dict, mock, repeats: int, timeout: float, syscalls: bool
) -> None:
    """Time the unsaved turn for every row, then count its flushes in separate runs."""
    timed: list[list[dict]] = [[] for _ in runners]
    counted: list[list[dict]] = [[] for _ in runners]
    for by_row, traced in [(timed, False)] + ([(counted, True)] if syscalls else []):
        for _ in range(max(1, repeats)):
            for index, runner in enumerate(runners):
                result = results[index]
                if result["error"] or result.get(SCENARIO) is not None:
                    continue
                method = getattr(runner, SCENARIO, None)
                if method is None:
                    result[SCENARIO] = {"skipped": f"{runner.label} documents no run that keeps no session"}
                    continue
                root, cwd = roots[runner.name]
                try:
                    run = method(mock, root, cwd, timeout, syscalls=traced)
                except Exception as exc:  # noqa: BLE001
                    run = {"ms": None, "peak_rss_bytes": None, "tool_roundtrip": None,
                           "error": str(exc)[:300]}
                by_row[index].append(run)
    for index, result in enumerate(results):
        if result["error"] or result.get(SCENARIO) is not None:
            continue
        flushes = bc.summarize(
            run["fsync_calls"] for run in counted[index] if run.get("fsync_calls") is not None
        )
        result[SCENARIO] = {
            **bco.summarize(timed[index]),
            "fsync_calls": flushes["median"] if flushes else None,
            "fsync_calls_summary": flushes,
            "syscall_runs": counted[index],
        }


def markdown_section(results: list[dict], scenario_row, fmt_calls) -> list[str]:
    rows = [
        scenario_row(result, SCENARIO, results) + [fmt_calls((result.get(SCENARIO) or {}).get("fsync_calls"))]
        for result in results
    ]
    return [
        "**Unsaved one-shot** (the one-shot turn with each tool told to keep no session, "
        "so the flush counts compare like with like)",
        "",
        bc.markdown_table(HEADERS, rows),
        "",
    ]
