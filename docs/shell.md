# Running commands

## Pick the tool

| You want | Tool |
| --- | --- |
| Run a command and wait for it | `bash` |
| A long job or a server that keeps running | `bash` with `name` (or `run_in_background: true`), then `wait` |
| Be told when a file changes or a one-off command ends | `monitor` |
| Python with state kept between cells | `eval` |
| See what a program does: stop it, step, read variables | `debug` |
| A script that calls several tools with loops or filters | `codemode` (JavaScript) |
| Several independent tool calls at once | `batch` |

## `bash`

| Argument | Meaning |
| --- | --- |
| `command` | The shell command |
| `cwd` | Directory for this call; later calls reuse it, persisted as `shell_dir` across restarts and resumes (cleared by `horon session move --apply`) |
| `timeout` | Milliseconds, default 120,000, max 600,000, `0` disables. A value from 1 to 999 is read as seconds (`601..=999` clamps to `600000ms` with a note) |
| `run_in_background` | Return at once; the task id is in the result |
| `name` | 1–48 chars of `a-z0-9._-`. Naming always runs in the background and ignores `timeout`. `""` counts as omitted |
| `ready` | For a named service: `log` regex and/or `port` to wait for, `timeout_secs` (default 30) |
| `notify`, `wake` | When a background task ends: `notify` (default) shows the user a notice, `wake` goes on with the result: in the running turn at its next step, else in a new turn |
| `notify_pattern` | Regex on output lines of a background task; a match notifies the session. `""` counts as omitted |

- Stopping the turn ends a command it still waits for: SIGTERM to all of its processes, and SIGKILL one second later. So does stopping a turn whose subagent runs the command. A background task goes on.
- Output over 30,000 bytes becomes head, tail and the lines that mention errors, with the full text at an `artifact://` address.
- The result is what a terminal would show at the end: no color codes, and a progress bar that redraws its line is one line, with the number of earlier states left out. This holds for `eval` and background tasks too.
- Output that is not UTF-8 is kept, with undecodable bytes shown as `�`. A binary file printed by accident becomes one line that says so. A shell that a signal killed ends with `Signal: <name>`.
- A command has nothing to read: one that asks a question sees the end of its input at once. It has no terminal either, so `sudo`, `ssh` or `git` that want a password fail at once and say so.
- A command ends when its shell does. A process it left running with `&`, such as a server, goes on: as a background task when it still holds the output of the command, else unseen. `horon run` and `horon repl` stop both when they end.
- A command that reaches `timeout` is not stopped. It goes on as a background task; the result shows its last lines, and `wait` `output` shows what it printed since.
- `HORON_AGENT_SCRATCH_DIR` and `TMPDIR` point at the session's scratch folder; `eval` cells get the same variables.
- In a session of the daemon (the TUI, an editor, an SDK), a command has what your login files set up: the variables, functions and aliases of `~/.bash_profile` or `~/.profile`. A change to those files counts from the next command.
- A command that looks destructive (for example `rm -rf` of a broad path) goes through the destructive-command gate ([safety.md](safety.md)).
- A command runs without a terminal, so `man` and `less` print everything and `sudo` does not wait for keys nobody can press. `pty: "always"` in the call, or `[tools] bash_pty = "always"`, gives it one.

## Background tasks: `wait`

| Action | Use |
| --- | --- |
| `wait` (`wait_mode` `any`, `all`, `first_failure`) | Block until tasks finish; prefer this to polling or `sleep` |
| `list`, `status` | What is running |
| `output`, `tail` | Read output so far |
| `cancel` | Stop a task (`task_id` or the `name` of a named service) |
| `watch` / `delivery` / `subscribe` | Change what happens when it ends (`notify`, `wake`) |
| `cleanup` (`dry_run`, `max_age_hours`), `retention` | Reclaim old task artifacts |

`horon run` ends with its answer, so it stays open only for work that still has to wake the agent, and then goes on with the result:

| Work that is still going | What a run does when the answer ends |
| --- | --- |
| A task with `wake: true`, a `swarm` plan or `await_members` | Waits for its end |
| A task with only `stall_wake_seconds` | Waits until it ends or goes quiet for that long |
| A `monitor` | Waits for its command to end, or for the first change of its file |
| Anything else, such as a server started with `run_in_background` | Does not wait. The work stops with the run, and so do the processes it started |

A run waits up to 30 minutes in all, or as long as `--max-time` allows, and says on stderr what it waits for. Ctrl-C ends it. A run with `--output-schema` ends when the value is submitted. `horon repl` shows its prompt meanwhile and starts the turn when the result comes; at the end of piped input it waits as a run does.

Task output lives in a folder of your user only, `horon-agent-bg-tasks-<user id>` in the system's temporary folder. When that folder cannot be used, a background task is refused instead of started.

When the artifact budget is full, `HORON_AGENT_JOBS_ARTIFACT_RETENTION=rotate` (default) deletes the oldest; `preserve` refuses new tasks.

## `monitor`

`action: create` with `kind: file` (absolute `path`) or `kind: command` (`command`, `cwd`); `list`, `inspect`, `cancel`, `rearm`. A command monitor needs the same approval as `bash`, and so does `rearm`. A restored session marks command monitors that were still running `needs_rearm` instead of restarting processes.

A change wakes you with one line that says what changed, at most every 30 seconds for one monitor; what happens in between is counted in the next wake. A monitor is `stopped` once its command ended, draining buffered output before exit so its last wake gives the exit status and the trailing output line.

## `eval`

- Needs Python 3.10+ on `PATH`; one cell per call (`code`, `timeout` 1–3600 s, default 30, `reset: true` for a fresh kernel). State persists while the kernel lives and the directory stays the same. Captures both text stdout and binary `sys.stdout.buffer` writes, and drops any controlling TTY so subprocesses never steal terminal input.
- Approval follows the same tiers as `bash`. Python runs with the agent user's OS permissions, not inside the QuickJS sandbox. See [safety.md](safety.md).
- Inside a cell: `await tool.read(file_path="x")`, `await tool.bash(command="...")`; a refusal raises `RuntimeError`.
- Inline output up to 50 KiB; more is kept at an `artifact://` address.

## `debug`

Runs a program under the debugger that is installed. Prefer it to adding print statements when a wrong value has to be traced.

| Program | Debugger | When it is missing |
| --- | --- | --- |
| Rust, C, C++, Swift, Zig: an executable built with debug info | `lldb-dap` (LLVM or Xcode), else gdb 14+ | install LLVM or gdb |
| A `.py` file, or `module` such as `pytest` | debugpy, from the project's virtual environment first | `pip install debugpy` |
| A `.go` file, a package folder or a `_test.go` file | Delve | `go install github.com/go-delve/delve/cmd/dlv@latest` |

| Action | Use |
| --- | --- |
| `start` (`program` or `module`, `args`, `cwd`, `env`, `stop_on_entry`), `attach` (`pid`) | Begin; one program per session, a new one replaces it |
| `breakpoints` | Set `breakpoints` and `remove` others. `start` and `attach` take `breakpoints` too |
| `continue`, `step` (`step`: `over`, `into`, `out`), `pause` | Go on until the next stop, at most `timeout_secs` (default 30, up to 300) |
| `variables`, `evaluate` (`expression`), `stack`, `threads` | Look closer; `frame` picks a caller by its position |
| `output`, `stop` | Read what it printed; end it |

- A breakpoint is `path:line` or a function name, with an optional condition: `src/a.py:12 if n == 3`.
- Every stop already shows the place with its source lines, the exception, the local variables, the callers and new output, so a separate `stack` or `variables` call is rarely needed.
- A breakpoint that was moved or could not be set is reported with the reason.
- A call that ends in `Still running.` waited its whole limit: `continue` waits on, `pause` interrupts.
- `start`, `evaluate` and stepping ask for approval like `bash`, a program `bash` would refuse is refused here too, and `[sandbox]` confines the debugger with its program. With the sandbox on, `attach` is refused.
- The program ends with the session, and after the idle window of `[server] idle_hibernation_secs`.

## `codemode`

Runs a QuickJS program with no direct filesystem, network, or process access. Send the body of an async function as `code` (unknown input fields are rejected strictly). Use `listTools()` and `describeTool(name)` to inspect the session's available tools, then call one with `await tools.<name>({...})` or `await callTool(name, args)`. Allowed MCP tools work the same way. `codemode` and `batch` are excluded inside the program; `Promise.all` can run independent calls. A failing call throws, and any earlier effects are not rolled back. Session tool policy still applies. Use a direct tool for one simple operation.

Limits are 64 MiB of QuickJS heap, 300 seconds, and 2,000 dispatched calls per run. Code Mode is available by default in builds with QuickJS (not FreeBSD); `[tools] codemode = false` disables it. Use Python Eval for Python-specific computation or a persistent kernel, not as an equivalent sandbox.

## `batch`

`tool_calls`: an array of independent calls run in parallel. Do not put calls that depend on each other's results in one batch.
