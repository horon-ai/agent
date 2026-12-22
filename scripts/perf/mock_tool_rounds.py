"""The mock model's plan for the tool-speed comparison: one tool call after another.

Every agent gets the same work in the same order: run a command, read a file,
write a file, search a folder, six times over. The call goes to the agent's own
tool for the job, found by name and filled in from the schema the agent sent. An
agent without such a tool does the job through its shell, as its own prompt tells
a model to, and the result says so.

Each call differs from the last in its argument, so neither a result cache nor a
guard against repeated calls answers for the tool.
"""

from __future__ import annotations

import re
from dataclasses import dataclass

MARKER = "[bench:rounds]"
# A later prompt in the same conversation: answered at once, so the run costs
# what opening and extending a long conversation costs.
RESUME_MARKER = "[bench:resume]"
OPERATIONS = ("shell", "read", "write", "search")
ROUNDS = 6
CALLS = ROUNDS * len(OPERATIONS)

_ROOT = re.compile(r"root=(\S+)")
_TOOL_NAMES = {
    "read": ("read", "readfile", "viewfile", "view", "file.read"),
    "write": ("write", "writefile", "createfile", "file.write"),
    "search": ("grep", "agentgrep", "grepsearch", "searchfiles", "grepfiles", "ripgrep"),
}
_PATH_PROPS = ("filepath", "path", "file", "targetfile", "filename")
_CONTENT_PROPS = ("content", "contents", "text", "filetext")
_PATTERN_PROPS = ("pattern", "query", "regex")


@dataclass(frozen=True)
class Offered:
    """One tool of a request: its name, its properties and the required ones."""

    name: str
    props: dict
    required: list[str]
    # Whether the tool tells the model to write for cmd.exe.
    cmd: bool = False


@dataclass(frozen=True)
class Call:
    operation: str
    round: int
    tool: str
    arguments: dict
    # `tool` for the agent's own tool, `shell` when the shell did the job.
    via: str


def prompt(root: str) -> str:
    return f"{MARKER} root={root} Do the work step by step with your tools, then reply with mock-ok."


def resume_prompt() -> str:
    return f"{RESUME_MARKER} Reply with mock-ok."


def read_path(root: str, number: int) -> str:
    return f"{root}/read/file-{number}.txt"


def write_path(root: str, number: int) -> str:
    return f"{root}/written-{number}.txt"


def written_text(number: int) -> str:
    return f"bench-write-{number}-"


def at(step: int) -> tuple[str, int]:
    """The operation of a call by its position, and the round it belongs to."""
    return OPERATIONS[step % len(OPERATIONS)], step // len(OPERATIONS)


def proof(operation: str, number: int) -> str | None:
    """Text that only a call that worked brings back; a write is checked on disk.

    None of it stands in a call's own arguments, so an agent that repeats the
    command beside its error does not pass for one that ran it.
    """
    return {
        "shell": f"bench-shell-{number}-",
        "read": f"bench-read-{number}-",
        "search": f"hit-{number}.txt",
    }.get(operation)


def _plain(name: str) -> str:
    return name.casefold().replace("_", "").replace("-", "")


def _property(tool: Offered, wanted: tuple[str, ...]) -> str | None:
    plain = {_plain(name): name for name in tool.props}
    return next((plain[name] for name in wanted if name in plain), None)


def _choice(schema, wanted: tuple[str, ...]):
    options = schema.get("enum") if isinstance(schema, dict) else None
    if not isinstance(options, list) or not options:
        return None
    return next((option for option in options if option in wanted), options[0])


def _filled(tool: Offered, arguments: dict) -> dict:
    """``arguments`` plus a harmless value for every other required property."""
    values = {"integer": 1, "number": 1, "boolean": False, "array": [], "object": {}, "null": None}
    filled = dict(arguments)
    for name in tool.required:
        if name in filled:
            continue
        schema = tool.props.get(name) or {}
        chosen = _choice(schema, ("grep", "content"))
        kind = schema.get("type")
        # A strict schema requires every property and lets the unused ones be null.
        if isinstance(kind, list):
            kind = "null" if "null" in kind else next(iter(kind), None)
        if kind == "null":
            filled[name] = None
        else:
            filled[name] = chosen if chosen is not None else values.get(kind, "bench")
    return filled


def _own_tool(operation: str, offered: list[Offered], root: str, number: int) -> tuple[Offered, dict] | None:
    for tool in offered:
        if _plain(tool.name) not in _TOOL_NAMES[operation]:
            continue
        path = _property(tool, _PATH_PROPS)
        if operation == "read" and path:
            return tool, {path: read_path(root, number)}
        if operation == "write":
            content = _property(tool, _CONTENT_PROPS)
            if path and content:
                return tool, {path: write_path(root, number), content: written_text(number) + "\n"}
        if operation == "search":
            pattern = _property(tool, _PATTERN_PROPS)
            if not pattern:
                continue
            arguments = {pattern: f"needle-{number}-"}
            if path:
                arguments[path] = f"{root}/tree"
            mode = tool.props.get("mode")
            if "grep" in ((mode or {}).get("enum") or []):
                arguments["mode"] = "grep"
            return tool, arguments
    return None


def _command(operation: str, root: str, number: int, cmd: bool) -> str:
    # The shell takes the caret or the quotes out, so what it prints is not what
    # it was given.
    if cmd and operation == "shell":
        return f"echo bench-^shell-{number}-"
    # Forms that bash, zsh and PowerShell all accept.
    return {
        "shell": f'echo bench-"shell"-{number}-',
        "read": f"cat '{read_path(root, number)}'",
        "write": f"echo {written_text(number)} > '{write_path(root, number)}'",
        "search": f"grep -rn needle-{number}- '{root}/tree'",
    }[operation]


def next_call(step: int, text: str, offered: list[Offered], shell: tuple[str, str] | None) -> Call | None:
    """The call after ``step`` earlier ones, or None when the work is done.

    ``text`` is the prompt that carries :data:`MARKER`, and ``shell`` the agent's
    shell tool with the name of its command property.
    """
    found = _ROOT.search(text)
    if step >= CALLS or found is None:
        return None
    root = found.group(1)
    operation, number = at(step)
    if operation != "shell" and (own := _own_tool(operation, offered, root, number)):
        tool, arguments = own
        return Call(operation, number, tool.name, _filled(tool, arguments), "tool")
    if shell is None:
        return None
    name, command = shell
    tool = next((tool for tool in offered if tool.name == name), Offered(name, {}, []))
    arguments = _filled(tool, {command: _command(operation, root, number, tool.cmd)})
    return Call(operation, number, name, arguments, "tool" if operation == "shell" else "shell")
