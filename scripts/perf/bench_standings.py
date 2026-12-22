"""Who is first in every cell: one table over everything the agents are compared on.

Each row is one measurement and lower is better in all of them. The best value is
bold, and the last column is horon's place among the agents that have a value.
An agent without a value is shown as a dash and never counted as beaten.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

import bench_common as bc
import bench_request_bytes as brb
import mock_tool_rounds as rounds


@dataclass(frozen=True)
class Row:
    label: str
    # (name, label, value) per agent, in table order.
    values: list[tuple[str, str, float | None]]
    fmt: Callable[[float], str]


def _at(result: dict, *path):
    value = result
    for key in path:
        value = value.get(key) if isinstance(value, dict) else None
    return value if isinstance(value, (int, float)) and not isinstance(value, bool) else None


def _count(value: float) -> str:
    return f"{value:.0f}" if float(value).is_integer() else f"{value:.1f}"


def _first_request(result: dict) -> float | None:
    offsets = [run["request_offsets_ms"][0] for run in (result.get("oneshot") or {}).get("runs") or []
               if run.get("request_offsets_ms")]
    summary = bc.summarize(offsets)
    return summary["median"] if summary else None


def _request_bytes(result: dict) -> float | None:
    # The one-shot rows of some agents run with a short tool list; the tool
    # rounds run with the tools a user has.
    first = brb.usual_request(result.get("tool_rounds"))
    return first.get("body_bytes") if first else None


def _scenario(name: str, field: str):
    def read(result: dict) -> float | None:
        record = result.get(name) or {}
        # A run whose tool call never came back did less work than the others.
        failed = record.get("status") == "failed" or False in (
            record.get("tool_round_trip"), record.get("tool_roundtrip"))
        return None if failed else _at(record, field)
    return read


def _operation(name: str):
    return lambda result: _at(result, "tool_rounds", "operations", name, "ms")


def _memory(field: str):
    return lambda result: _at(result, "sessions_memory", field)


COMPARE = (
    ("One prompt, start to answer", _scenario("oneshot", "ms"), bc.fmt_ms),
    ("One prompt, until the first model request", _first_request, bc.fmt_ms),
    ("One prompt, peak memory", _scenario("oneshot", "peak_rss_bytes"), bc.fmt_bytes),
    ("One prompt that keeps no session", _scenario("oneshot_unsaved", "ms"), bc.fmt_ms),
    ("Size of a model request with the usual tools", _request_bytes, bc.fmt_bytes),
    ("Disk flushes when no session is kept", _scenario("oneshot_unsaved", "fsync_calls"), _count),
    ("Loading a skill", _scenario("skill", "ms"), bc.fmt_ms),
    ("Loading a skill, peak memory", _scenario("skill", "peak_rss_bytes"), bc.fmt_bytes),
    ("Calling an MCP tool", _scenario("mcp", "ms"), bc.fmt_ms),
    ("Calling an MCP tool, peak memory", _scenario("mcp", "peak_rss_bytes"), bc.fmt_bytes),
    ("Tool: shell command", _operation("shell"), bc.fmt_ms),
    ("Tool: read a file", _operation("read"), bc.fmt_ms),
    ("Tool: write a file", _operation("write"), bc.fmt_ms),
    ("Tool: search 300 files", _operation("search"), bc.fmt_ms),
    (f"Resuming a conversation of {rounds.CALLS} tool calls", lambda result: _at(result, "resume", "ms"), bc.fmt_ms),
    ("Memory of the first session", _memory("first_session_idle_rss_bytes"), bc.fmt_bytes),
    ("Memory of each further session", _memory("each_additional_idle_rss_bytes"), bc.fmt_bytes),
    ("Memory of the first session after its turns", _memory("first_session_post_turn_rss_bytes"), bc.fmt_bytes),
    ("Memory of each further session after its turns", _memory("each_additional_post_turn_rss_bytes"), bc.fmt_bytes),
    ("Threads of the first session", _memory("first_session_threads"), _count),
    ("Threads of each further session", _memory("each_additional_threads"), _count),
    ("Open files of the first session", _memory("first_session_fds"), _count),
    ("Open files of each further session", _memory("each_additional_fds"), _count),
    ("`--version`", lambda result: _at(result, "version_ms", "summary", "median"), bc.fmt_ms),
    ("Install size", lambda result: _at(result, "install_size_bytes"), bc.fmt_bytes),
)


def agents(results: list[dict]) -> list[dict]:
    """The rows that are agents of their own: a second horon build is not a rival."""
    return [result for result in results if result["name"] == "horon" or not result["name"].startswith("horon-")]


def rows_of(results: list[dict], measurements) -> list[Row]:
    """The measurements at least one agent has a value for."""
    table = []
    for label, read, fmt in measurements:
        values = [(result["name"], result["label"], read(result)) for result in agents(results)]
        if any(value is not None for _name, _label, value in values):
            table.append(Row(label, values, fmt))
    return table


def compare_rows(results: list[dict]) -> list[Row]:
    return rows_of(results, COMPARE)


def place(row: Row, name: str = "horon") -> tuple[int, int] | None:
    """The agent's place and how many agents have a value. Equal values share a place."""
    known = {agent: value for agent, _label, value in row.values if value is not None}
    if name not in known:
        return None
    return 1 + sum(1 for value in known.values() if value < known[name]), len(known)


def markdown(rows: list[Row]) -> list[str]:
    """The table with its headline; empty when there is nobody to compare with."""
    if not rows or len(rows[0].values) < 2:
        return []
    # A cell nobody else has a value for is no contest, and winning it says nothing.
    places = [found if found and found[1] > 1 else None for found in map(place, rows)]
    first = sum(1 for found in places if found and found[0] == 1)
    ranked = sum(1 for found in places if found)
    table = []
    for row, found in zip(rows, places):
        known = [value for _name, _label, value in row.values if value is not None]
        best = min(known) if len(known) > 1 else None
        cells = ["—" if value is None else f"**{row.fmt(value)}**" if value == best else row.fmt(value)
                 for _name, _label, value in row.values]
        table.append([row.label, *cells, f"{found[0]} of {found[1]}" if found else "—"])
    headers = ["Lower is better", *(label for _name, label, _value in rows[0].values), "horon's place"]
    return [
        f"**Standings**: horon is first in {first} of {ranked} cells that another agent has a value in too. The best "
        "value of a row is bold, and a dash means that there is no such value, or no place without a rival; the "
        "tables below say why.",
        "",
        bc.markdown_table(headers, table),
        "",
    ]
