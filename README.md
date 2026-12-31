<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="packages/docs-site/images/reference/assets/hero-dark.png">
    <img src="packages/docs-site/images/reference/assets/hero-light.png" alt="Horon Agent. One engine. Two modes." width="720">
  </picture>
</p>

<p align="center">
  <strong>One agent, two equal modes. A program drives it, or you drive it from the terminal, over Chat Completions, Responses, Anthropic Messages or Gemini generateContent.</strong>
</p>

<p align="center">
  Language: <strong>English</strong> | <a href="README.ko.md">한국어</a>
</p>

<p align="center">
  <a href="https://github.com/horon-ai/agent/releases/latest"><img src="https://img.shields.io/github/v/release/horon-ai/agent?style=flat&amp;colorA=222222&amp;colorB=58A6FF" alt="Latest release"></a>
  <a href="https://github.com/horon-ai/agent/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/horon-ai/agent/ci.yml?branch=main&amp;style=flat&amp;colorA=222222&amp;colorB=3FB950" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/horon-ai/agent?style=flat&amp;colorA=222222&amp;colorB=58A6FF" alt="License: MIT"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&amp;colorA=222222&amp;logo=rust&amp;logoColor=white" alt="Rust"></a>
</p>

horon agent is one agent with two equal modes on one engine. In headless mode a program drives a session: a one-shot command, an SDK, an editor over ACP, or a host program over stdio RPC. In TUI mode a person drives it from the terminal through the `horon-tui` client. Both modes attach to the same daemon and share its sessions, tools, MCP servers and configuration. They differ only in who is on the other end, and neither is a reduced form of the other.

Model calls speak one of four wires, picked by the profile's `type`: OpenAI Chat Completions, OpenAI Responses, Anthropic Messages or Gemini generateContent. One provider runtime posts directly to the configured endpoint.

Each release ships two binaries built from the same tag. The agent binary `horon-agent` serves headless mode and runs the daemon both modes attach to; it never draws a full-screen terminal UI. The TUI binary `horon-tui` is a separate package built on the agent SDK and published beside it as its own archive.

| Mode | Who drives it | Entry points |
| --- | --- | --- |
| Headless | A program | `run`, `serve`, `api-bridge`, `acp`, `rpc` |
| TUI | A person at a terminal | bare `horon`, which replaces itself with `horon-tui` |

## Numbers

![Benchmark summary: horon against seven tools](packages/docs-site/images/reference/performance/charts/00-summary.svg)

- One history page from a 100k-event session reads 18,554 B instead of 62,169,922 B and takes 5.9 ms instead of 26.2 s; a 200 MiB source hash peaks at 65,600 B instead of 268,435,520 B.
- The agent comparison against jcode and six other tools is the generated table under [Benchmarks](#benchmarks); its numbers come from a GitHub Actions run, never from a developer machine.

![Session store: one request, before and after the plan](packages/docs-site/images/reference/performance/charts/record-01-session-store.svg)

Every number above is a measured value with its run recorded in [agent.horon.ai/reference/performance/results](https://agent.horon.ai/reference/performance/results); the method and its limits are in [agent.horon.ai/reference/performance/benchmark](https://agent.horon.ai/reference/performance/benchmark). [Install](#install) takes one command.

## Install

**macOS · Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/horon-ai/agent/main/scripts/install/install.sh | bash
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/horon-ai/agent/main/scripts/install/install.ps1 | iex
```

**Container (Linux, amd64 and arm64)**

```sh
docker run --rm ghcr.io/horon-ai/agent:latest --version
```

**From source** (Rust 1.99 or newer, edition 2024)

```sh
cargo build --release -p horon-agent
./target/release/horon-agent --version
```

The installer downloads the release archive along with `SHA256SUMS` and hands both to `horon install-release`, which verifies the checksum, stages an immutable version directory and switches the `stable` and `current` links. A version directory that already holds different bytes is refused, not overwritten ([details](https://agent.horon.ai/reference/release/install)).

It links three launchers: `horon`, the command every example here uses; `hrn`, the same command under a shorter name; and `horon-agent`, the executable's own name. All three run the same file. Data lives in `~/.horon`, which `HORON_HOME` overrides; releases up to v0.1.1 use `~/.horon-agent`.

Release assets cover Linux (x86_64, aarch64), macOS (aarch64, x86_64), Windows (x86_64, aarch64) and FreeBSD (x86_64).

A first install on a terminal ends with `horon setup`, which checks the interactive client, a model provider, git, Python 3.10+ (for `eval`) and, on a Linux desktop, the clipboard reader, and installs the missing packages with Homebrew, apt-get, dnf, pacman, zypper, apk, pkg, winget or Scoop after one confirmation. `HORON_NO_SETUP=1` skips it; run `horon setup` any time, or `horon setup --check` to only report.

## Quick start

Point the agent at an endpoint. The profile's `type` picks the wire; this one is a local Chat Completions server and needs no key.

```toml
# ~/.horon/config.toml
[provider]
default_provider = "local"

[providers.local]
type = "openai-compatible"
base_url = "http://127.0.0.1:11434/v1"
auth = "none"
default_model = "my-model"
```

For a hosted endpoint, use `auth = "bearer"` and `api_key_env = "MY_API_KEY"` instead. Then check readiness and run a turn:

```sh
horon provider current --json   # "ready": true once a profile resolves
horon run "summarize this repo"
```

<p align="center">
  <img src="packages/docs-site/images/reference/assets/terminal-run.svg" alt="Terminal transcript: provider current reports ready, then horon run executes an ls tool call and the model answers mock-ok" width="860">
</p>

<sub>Captured from a real run of a `dev` build against the repository's deterministic mock model server (`scripts/perf/mock_llm_server.py`), with an isolated home directory. The model reply is the mock's fixed text.</sub>

With no profile configured, a model call stops before the network and names the missing `[providers.<name>]` table. [agent.horon.ai/reference/provider/model](https://agent.horon.ai/reference/provider/model) lists every key: `headers`, `extra_body`, `context_window`, and built-in profiles such as `openrouter`, `zai`, `kimi` and `ollama`.

Set `stream_first_event_timeout_secs` and `stream_idle_timeout_secs` in a named profile to limit startup and pauses during a streamed reply independently.
Set `max_in_flight_requests` to cap concurrent requests across sessions using the same profile.
Use `/modelpreset` in the terminal, or `--model-preset <name>` at launch, to switch the main model and effort and every subagent's together with a named [model preset](https://agent.horon.ai/reference/provider/model#session-model-presets).
Use `horon --isolated-profile <name>` to keep config, sessions, credentials and daemon sockets in an isolated local profile ([install notes](https://agent.horon.ai/reference/release/install#launcher-aliases-horon-hrn)).

## Ways to run it

Headless mode covers every subcommand below except bare `horon`, which opens TUI mode. `horon repl` is a plain line prompt served by the agent binary itself, for someone who wants no full-screen client.

| Command | What it does |
| --- | --- |
| `horon` (no subcommand) | Checks terminal handoff conditions first; if met, starts the server if needed and replaces itself with the `horon-tui` client beside it, with keybindings, user files and a settings screen ([docs](https://agent.horon.ai/reference/runtime/tui)). A pipe, `HORON_NO_TUI=1` or a missing sibling starts no daemon, names the condition and its remedy (the install command only when `horon-tui` is missing), and exits `1`. |
| `horon run "<message>"` | Sends one message, runs tools until the turn ends, then exits. Use `--thinking` and `--service-tier` to set [model options](https://agent.horon.ai/reference/provider/model#configuration), `--no-pty` to run shell tools through pipes, `--no-session` to keep the run in memory, `--add-dir <path>` (repeatable) to list extra workspace directories in the session context, [`--max-time`](https://agent.horon.ai/reference/runtime/turns#run-deadline) to limit the run, and `--warn-cost` or `--max-cost` to watch its estimated spend. |
| `horon repl` | One line at a time in the terminal, without the full-screen client. |
| `horon serve` | Background agent daemon on a Unix socket (`HORON_AGENT_SOCKET`). |
| `horon api-bridge` | Harness API on a local socket for SDK clients (`HORON_AGENT_API_SOCKET`): a Unix socket, or a named pipe on Windows. `--api-bind IP:PORT` also serves it on TCP with a bearer credential. |
| `horon api-credentials issue|rotate|revoke|list` | Issue, rotate, revoke or list the bearer tokens a TCP-exposed harness API accepts; the token is printed once ([docs](https://agent.horon.ai/reference/protocol/harness-api)). |
| `horon acp` | ACP v1 and v2 adapter on stdio, for editors. |
| `horon` inside Tern | Opens native Tern structured chat automatically with no plugin or Python required. `horon install-release` and `horon update` register `horon` in Tern's `settings.json`; set `HORON_NO_TERN=1` or run `tern plain horon` to stay in terminal mode. The optional [Tern plugin](packages/tern-plugin/README.md) adds horon.ai owl-eye tab icons, the dotted dawn, command-palette shortcuts, and the Magpie quota widget. |
| `horon stats --from 2026-11-01 --through 2026-11-21` | Report stored token usage by UTC date, provider, and model. Add `--json` for structured output. In the terminal client, `/stats` reports the attached session. |
| `horon persona list\|show\|use\|new\|set\|delete\|reset\|validate` | Manages personas, the agent's name and voice; `horon run --persona <selector>` uses one for a single run ([docs](https://agent.horon.ai/reference/runtime/persona)). |
| `horon config show` / `horon config check` | `show` is read-only: lists effective settings with their source layer (`default`, `file`, `env`, `cli`) and never prints credentials (`--json` for structured output). `check` validates `config.toml` with the startup loader (applying one-time legacy `swarm_spawn_mode` migration), rejects malformed TOML, unknown keys, and an unknown `[provider] default_provider`, names the invalid entry, and exits `1` when invalid. |
| `horon rpc` | stdio JSONL RPC adapter for a host program that owns the process: one JSON command per line in, one frame per line out ([docs](https://agent.horon.ai/reference/protocol/rpc)). `--mode rpc` selects the same adapter. |
| `horon completions <bash\|zsh\|fish>` | Prints a shell completion script without starting a daemon. |
| `horon stream-rules [TEXT]` | Validates stream rules and previews matching rules for assistant text offline. |
| `horon tokens [TEXT]` | Estimates UTF-8 tokens offline from inline text, stdin, or `--file`. `--model` selects a known tokenizer family and the output labels any fallback. |
| `horon session cache [--apply] [--json]` | Lists the regenerable cache files of sessions no running agent owns and their sizes. It writes nothing until `--apply`, and never touches original logs, blobs or the runtime journal. |
| `horon agents` | Lists subagent roles with their sources, effective model and effort, and tools; `create`, `edit`, `rename`, `delete`, `reset` and `set` manage them without starting a session. |
| `horon provider status [--json]` | Reports each configured profile's credential source and local status (`authenticated`, `unauthenticated`, or `unknown`) without printing credentials or contacting a provider. |
| `horon skills list [--json]`, `horon skills install <source> --approve` | Lists skills with the source and commit of installed ones, or installs one through the managed-skill installer from an https, ssh or file source or a local directory, which needs no git repository. Needs `[tools] managed_skills = true`. |
| `horon provider failover [--json]` | Shows the retry budget, whether a prompt the default profile cannot serve moves to another one, and the other profiles in the order they are tried, each excluded one with its reason. Read-only: no model request, no selection change, no credential. |
| `horon compact-text <FILE\|->` | Summarizes a UTF-8 text file (or stdin, up to 48 KiB, never modified) on stdout and lists what it left out on stderr. `--max-tokens` bounds the summary. |
| `horon cloud doctor [--host <alias>]` | Checks that an SSH host is reachable and runs a horon-agent that supports `cloud move`, before you move a session. It prints one `ready`, `unreachable` or `incompatible` line with the next step, sends no session data and exits nonzero unless the host is ready. |
| `horon changelog [VERSION] [--json]` | Prints the published release notes of VERSION (default: the running release) without updating or installing anything. If the notes cannot be read it prints the version and the release page instead. Control characters in the notes are removed. |
| `horon package install\|list\|verify\|invoke\|disable\|enable\|remove` | Manages extensions and plugins, imports compatible pi scripts and runs package commands in separate child processes ([docs](https://agent.horon.ai/reference/runtime/packages)). |
| `horon memory migrate [--dry-run]` | Imports the pre-wiki `memory/*.json` files into the per-user markdown wiki, reporting pages written and skipped. Idempotent; the JSON originals are never modified ([docs](https://agent.horon.ai/reference/runtime/memory#migration-from-json)). |
| `horon memory export <output> [--scope ...]` | Exports stored memory entries to a local file, masking recognizable credentials in exported fields and writing owner-only (`0o600`, `O_NOFOLLOW`) ([docs](https://agent.horon.ai/reference/runtime/memory#exporting-entries)). |
| `horon volume export\|import\|quiesce\|resume\|key\|delete-user\|deletion-status` | Backs up and restores the memory pages of one user's volume, freezes it for a snapshot or deletes it. `export` writes a tar of the memory pages with a metadata and manifest file, without sessions or configuration; `import` verifies it into a new, empty home and rebuilds the index; `quiesce` checkpoints and fences writes before a snapshot and `resume` lifts the fence; `delete-user` runs the durable deletion steps and reports `deleted` only after every one finished ([docs](https://agent.horon.ai/reference/runtime/memory#exporting-importing-and-deleting-a-volume)). |
| `horon images --session <id> [--json] [--copy <number> <dest>]` | Lists the images a session generated, read from that session's stored `generate_image` results. Only regular files directly inside `generated-images/` are listed; a path outside it, a symbolic link or a missing file is shown as refused and cannot be copied. `--copy` writes one image to a new local file and never overwrites. Nothing is uploaded. |

`horon run --wait-async "<message>"` waits for jobs started by that run and reports each final status once. Set `--max-time` to bound the turn and job wait together. A timed-out run exits nonzero and reports the job statuses it observed.

`horon run --system-template <FILE>` renders a text template once as the system prompt for that run. The variables are `{{cwd}}`, `{{date}}` and `{{model}}`. A value is never expanded again. An unknown variable, an unclosed `{{` or a template over 16 KiB is refused before any provider request.

`horon run --no-session "<message>"` keeps the run in memory. It writes no session log, checkpoint, catalog row or run journal under `$HORON_HOME`, so the run cannot be resumed or recovered afterwards, and a failed run leaves nothing behind either. The session id in `--json` and `--ndjson` output names no stored session. Logs, usage records and other non-session state are written as usual. It cannot be combined with `--resume`, `--continue` or `--goal`, which need a stored session. Tools that keep their own per-session files, such as `todo`, are not covered by this guarantee.

`horon run --warn-cost <USD>` prints one warning on stderr when the estimated spend of that run reaches the amount. `--max-cost <USD>` rejects an unpriced remote route upfront with exit `1` before sending requests (non-local `base_url`, even with `auth = "none"`), while an unpriced model on an explicitly local endpoint (loopback, private, link-local, `localhost`, `.local`, `.lan`, or `host.docker.internal`) runs with a stderr warning and reports unpriced counts separately without capping them. For priced routes, `--max-cost` sends no new model request once the estimate reaches the cap, and the run fails with a spend cap error. The estimate comes from each response's reported tokens and the pricing catalog. A request already sent settles and is counted, so the total can exceed the ceiling by what was in flight. Child agents owned by the same process are charged to the same run. Without either option, requests are unchanged. (Also note `horon run` exits `1` on guardrail, `length`, or empty turns, and `auto_poke` defaults to `6` follow-up turns; see [turns reference](https://agent.horon.ai/reference/runtime/turns#non-zero-failure-auto-poke-cap-and-spend-caps).)

`horon run --role plan=<model>`, `--prewalk <model|role:<name>>` and `--no-prewalk` change model roles and the `[prewalk]` handoff for that one launch without touching `config.toml`. An unknown role, an empty model, or a model the active profile does not list fails before any request, and `--no-prewalk` wins over both `[prewalk]` and `--prewalk` ([docs](https://agent.horon.ai/reference/provider/model#launch-overrides)).

`horon run --config overlay.toml "<message>"` layers a TOML file over `config.toml` for that run only. The flag is repeatable. Later files win per key, omitted keys inherit, and tables merge key by key. A file that does not parse names itself, and the merged result is validated before any provider work.

`horon run --system-prompt <text|@file>` replaces the system prompt for that run and `--append-system-prompt <text|@file>` adds up to 16 KiB after the composed prompt. The tool definitions are sent either way, an append keeps the base prompt in place, and neither flag affects another session or a default run.

`horon run --output-schema <schema|@file> "<message>"` prints only a JSON value that matches the JSON Schema. The model gets the validation errors and three more tries when a value does not match, and the run exits `1` when none does.

`horon run --plan --approve-plan "<message>"` approves the plan the model submits instead of waiting for an answer, so the run continues to its configured execution model (`[prewalk]`) under the normal approval policy. It requires `--plan`.

`horon run --approval write|all "<message>"` asks before file-changing calls (`write`) or before every call that is not read-only (`all`) for that run only. It can raise the approval mode but never lowers a stricter configured mode, and other sessions keep their own setting.

`horon acp` answers `initialize` with the highest protocol version both sides support, so v1 clients and v2 clients both work.

### Terminal client

`horon-tui` is TUI mode: a transcript pane that scrolls back and renders the model's Markdown, a multi-line editor that grows to eight rows, an approval prompt that parks a tool call and takes `y`, `a`, `n` or `esc`, model and session pickers, and a settings screen behind `/settings`. It is a separate package (`crates/tui`) on `horon-agent-sdk` and attaches to the same daemon and sessions as every other client, which is what keeps terminal libraries out of the agent binary.

It starts when you run bare `horon`, `hrn` or `horon-agent` on a terminal. Three conditions are checked first (before starting any daemon): stdin and stdout are both terminals, `HORON_NO_TUI` is unset, and `horon-tui` sits next to the running executable. When all three hold, the command starts the server if none is running and replaces itself with `horon-tui`, handing over the working directory so the new session belongs to the directory you ran it from, and the session id when you passed `--resume <id>` (a bare `--resume` opens the client's session list for that directory instead). When a condition fails, it starts no daemon, names the condition and its remedy (printing the install hint only when `horon-tui` is missing), and exits `1`, so scripts and CI get the reason rather than a client or orphan daemon.

Run `horon --continue` to reopen the most recently active saved session in the current working directory. Use `--resume <id>` to pick a specific session, or bare `horon --resume` to choose a main session in this directory (a pipe prints the full list). Leaving the client prints `horon --resume <id>` for the session you were in.

Run `horon` in a regular Orca terminal for automatic program status where the pane supports it. The [optional Orca plugin](packages/orca-plugin/README.md) only adds command-palette shortcuts; neither path adds native Orca chat or session history. On a machine with Paseo already configured, [the release installer can register Horon as a custom ACP provider](packages/paseo-plugin/README.md).

Use `horon --goal "Ship a fix" --goal-budget 1200` to attach an objective and token budget to a new session.

Use `horon --plan` to open a new terminal session in read-only plan mode, or `horon run --plan "<message>"` for one planning run. It needs `[tools] plan_mode = true`, conflicts with `--resume` and `--continue`, and fails before any model request otherwise. `/plan approve` ends read-only mode.

Use `horon --add-dir <path>` (repeatable) to open a session with extra workspace directories. Each path is resolved to an existing directory, a second spelling of the same directory collapses to one entry, and the list is part of the session context and stored with the session. In the client, `/dirs` lists it and `/dirs add <path>` or `/dirs remove <path>` changes it; removal never touches the directory. A listed root is workspace context, not an approval grant.

The installer fetches `horon-tui-<platform suffix>.tar.gz` beside the agent archive and verifies it against `SHA256SUMS`. That archive is optional: a release that does not publish one, a digest that does not match, a source build and FreeBSD all install or keep the agent alone with one warning line. User files are `$HORON_HOME/tui.toml`, `themes/<name>.json`, `keybindings.toml`, `commands/<name>.md` and the project's `.horon/commands/<name>.md`; every key is in [agent.horon.ai/reference/runtime/tui](https://agent.horon.ai/reference/runtime/tui).

### Editors (ACP)

Register `horon` (or `horon-agent`) with the argument `acp` as an external agent. In Zed (`settings.json`):

```json
{
  "agent_servers": {
    "horon agent": {
      "type": "custom",
      "command": "/absolute/path/to/horon",
      "args": ["acp"]
    }
  }
}
```

JetBrains and other ACP clients take the same two values. [agent.horon.ai/reference/protocol/acp](https://agent.horon.ai/reference/protocol/acp) covers the stdio contract and the v2 differences.

### Host programs (RPC)

A program that owns the process can drive the agent instead of handing it a terminal. `horon rpc`, or `horon --mode rpc`, reads one JSON command per line on stdin and writes one frame per line on stdout, with streaming turns, cancellation and session controls; the subcommand wins when a host passes both. stdout carries frames only, diagnostics go to stderr, and closing stdin ends the process. The mode speaks protocol version 1, so a frame over one mebibyte becomes an error instead of being chunked. This is neither the terminal client nor ACP: `horon-tui` attaches over the harness API, and RPC serves a host that cannot speak ACP ([docs](https://agent.horon.ai/reference/protocol/rpc)).

### SDKs

| Language | Package name | Location |
| --- | --- | --- |
| TypeScript | `@horon-ai/agent-sdk` | [`packages/sdk/typescript`](packages/sdk/typescript) |
| Python | `horon-agent-sdk` | [`packages/sdk/python`](packages/sdk/python) |

Both talk the harness API (protocol v1) over the `api-bridge` socket and can start their own daemon with `launch()`. Neither package is on npm or PyPI yet, so install from a source checkout; each SDK README has the steps.

## Features

<details>
<summary>All features</summary>

| Feature | What it does |
| --- | --- |
| Every built-in tool by default | A core session reaches every built-in tool. It sends twelve frequently used ones up front (`read`, `write`, `edit`, `apply_patch`, `bash`, `ls`, `agentgrep`, `todo`, `task`, `wait`, `web_search`, `webfetch`) plus `toolbox`, and `eval` when Python is on `PATH`; the rest are named in the system prompt and reached through `toolbox`, which keeps the first request small. A switch set to `false` removes a tool. Profiles: `core` (default), `full`, `acp`, `minimal`, `none` ([docs](https://agent.horon.ai/reference/runtime/tools)). |
| Append-only sessions | History is an event log at `<home>/sessions/<id>/events.jsonl`, with large payloads in content-addressed blobs. Archive, compaction and rewind append records and never delete an original. The `horon session` subcommands inspect, doctor, export, import, migrate, recover-to, archive and restore that store; `delete <id> --yes` is the one destructive command, and it refuses a session a running daemon has open ([docs](https://agent.horon.ai/reference/protocol/session-store)). |
| Edit safety | A journal backs `undo` for file edits, `redo` is on by default, and `edit` takes hashline anchors by default (`[tools] edit_mode`) ([docs](https://agent.horon.ai/reference/runtime/tools)). |
| Goal budgets | A continuation goal can carry `budget_tokens`. When the session's spend reaches it, the goal moves to `budget_limited`, gets one wrap-up turn that tells the model to record what it has, and stops; raising the budget and setting the goal back to `active` is an operator decision ([docs](https://agent.horon.ai/reference/runtime/turns)). |
| MCP and skills | `horon mcp` lists configured MCP servers and manages remote-server OAuth credentials; skills are read through `skill://` and managed with `manage_skill`. |
| Unattended runs | Turn recovery, `horon runtime-state` for durable pending inputs and `horon approvals` for a run that stopped waiting on a person ([docs](https://agent.horon.ai/reference/safety/safety)). |
| Agent-to-agent messaging | An `irc` mailbox bus, on by default (`[tools] irc = false` removes it), lets agents in one daemon `send`, `wait`, `inbox` and `list` ([docs](https://agent.horon.ai/reference/runtime/irc)). |
| Personas | Give the agent another name and voice (tone, length, Korean speech level, how it addresses you) from a validated TOML file: `horon persona`, `/persona` in the TUI or `run --persona`. A persona changes prose only, never tools, permissions or safety, and the default `horon` leaves the prompt as it is ([docs](https://agent.horon.ai/reference/runtime/persona)). |
| Native Tern chat | Running `horon` or `horon-tui` inside Tern opens native structured chat automatically with zero plugin or Python and shares the full `/` command catalog across TUI and ACP (`HORON_NO_TERN=1` or `tern plain horon` stays in terminal mode) ([docs](https://agent.horon.ai/reference/protocol/acp#subagents-in-tern)). |
| User-installed packages | `horon package` installs native executables, Node.js scripts and compatible pi extensions (bundled at install time and run in QuickJS inside a supervised Node child) with SHA-256 verification and separate child processes ([docs](https://agent.horon.ai/reference/runtime/packages)). |
| Other-agent compatibility | Reads workspace rules from `.horon/rules`, `.agents/rules` and `RULES.md` (`rule://`), optional foreign rule files (`[features] foreign_rules`), and Claude/Codex-style MCP config sources (`mcpServers`) ([docs](https://agent.horon.ai/reference/runtime/prompt)). |
| Ambient budgets and autoreview | Background ambient cycles enforce daily token and run budgets and support automated review passes beside interactive `/loop` and `/review` ([docs](https://agent.horon.ai/reference/runtime/turns)). |
| Persisted session state | Session preferences, active model and effort, extra directories and branch ancestry survive daemon restarts and are inherited when branching a session ([docs](https://agent.horon.ai/reference/protocol/session-store)). |
| GitHub Action | `uses: horon-ai/agent@<tag>` runs a prompt in a workflow on Linux, macOS or Windows and returns the answer as an output ([docs](docs/github-action.md)). |
| Browser | `browser` drives an installed Chromium-family browser with a profile of its own: it reads a page as text, clicks and types, reports the page's errors and takes pictures. It asks for approval like `bash` and is off under the sandbox ([docs](https://agent.horon.ai/reference/runtime/tools#browser-browser)). |
| Debugger | `debug` runs or attaches to a program under lldb-dap, gdb, debugpy or Delve, with breakpoints, stepping and variables, behind the same approval and sandbox as a command ([docs](https://agent.horon.ai/reference/runtime/tools#debugger-debug)). |
| Errors after edits | A language server that runs checks every file the model changes without holding the change up, and new errors reach the model before its turn ends ([docs](https://agent.horon.ai/reference/runtime/edit-diagnostics)). |
| Pull requests, issues, notebooks | `read pr://<number>` and `issue://<number>` show one page through your own `gh` sign-in; `.ipynb` files are read and edited as cells ([docs](https://agent.horon.ai/reference/runtime/tools#jupyter-notebooks-as-cells)). |
| Sandbox | `[sandbox] enabled = true` has the operating system keep the model's commands and file tools inside the workspace, with or without the network; off by default ([docs](https://agent.horon.ai/reference/safety/security#sandbox-for-commands)). |
| Loops and review | `/loop 10m <prompt>` repeats a prompt in the session, and `/review` has a second agent that does not edit review the working tree, a range, a commit or a pull request ([docs](docs/tui.md)). |
| Machine-wide settings | An administrator's `managed.toml` fixes settings for everyone on a machine ([docs](docs/configuration.md)). |
| OpenTelemetry | `[features] otel = true` sends traces, metrics and events without prompt, answer or tool text ([docs](docs/configuration.md#opentelemetry)). |
| Vim keys | `editor.vim = true` gives the terminal composer Vim's modes ([docs](docs/tui.md)). |
| Workspace trust | Project-local MCP config is skipped until its digest is trusted, and `--trust-workspace` records the decision ([docs](https://agent.horon.ai/reference/safety/security)). |
| TLS without OpenSSL | rustls with the union of bundled webpki roots and the OS trust store; the Linux binary needs only glibc, libm and libgcc_s ([docs](https://agent.horon.ai/reference/release/install)). |

</details>

## Architecture

<p align="center">
  <img src="packages/docs-site/images/reference/assets/architecture.svg" alt="Architecture: SDKs and editors over ACP reach the agent daemon through the harness API and the ACP adapter, and the terminal client horon-tui attaches the same way while a bare run hosts the agent in-process; the daemon stores sessions in an event log and calls the profile's endpoint directly" width="860">
</p>

Crate boundaries and platform adapters are in [agent.horon.ai/reference/architecture/crates](https://agent.horon.ai/reference/architecture/crates); the daemon, sessions and sockets are in [agent.horon.ai/reference/architecture/server](https://agent.horon.ai/reference/architecture/server). CI keeps terminal libraries out of the agent binary: `scripts/ci/check_headless_graph.py` fails if `ratatui`, `crossterm`, `horon-tui` or any `horon-agent-tui*` crate becomes reachable from `horon-agent`.

## Benchmarks

<!-- bench-summary:start -->

`.github/workflows/benchmark-docs.yml` rewrites this summary from the run's own `compare.json`; the version label is the binary each runner installed, not a hand-written constant.

Measured commit `0aa3e024d60e3a7798b87cbf43fce99bc3071098`, 2026-12-31 03:02 UTC. Each OS runs on a different machine, so compare inside a row.
jcode v1.12.0 (release `v1.12.0`, commit `770a7a7be28b89925fb87b12deb5b09919f25fba`).

| Linux (`ubuntu-24.04`) | horon | jcode | Claude Code | Codex CLI | OpenCode | pi | oh-my-pi (omp) | oh-my-openagent (omo) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| One-shot prompt time | 32.5 ms | 138.8 ms | 140.4 ms | 299.4 ms | 1.99 s | 300.4 ms | 1.33 s | 4.50 s |
| Skill invocation time | 29.9 ms | 43.4 ms | 125.1 ms | 354.7 ms | 2.24 s | 403.3 ms | 1.24 s | 5.03 s |
| MCP tool call time | 44.5 ms | 149.6 ms | 162.6 ms | 329.7 ms | 2.03 s | 432.0 ms | 2.29 s | 5.00 s |
| One-shot prompt memory | 42.2 MB | 56.0 MB | 149.5 MB | 218.7 MB | 603.8 MB | 125.9 MB | 329.7 MB | 485.0 MB |
| Memory per additional session | 101.1 KB | 158.7 KB | 144.2 MB | 169.1 MB | 10.9 MB | 140.8 MB | 373.4 MB | 375.3 MB |
| Install size | 96.1 MB | 159.8 MB | 653.1 MB | 436.4 MB | 647.5 MB | 125.4 MB | 360.1 MB | 685.1 MB |
| First model request, body / tool catalog bytes | 4,815 / 1,914 | 2,796 / 1,101 | 49,460 / 31,486 | 37,543 / 16,738 | 2,659 / 0 | 5,598 / 2,841 | 35,173 / 20,152 | 31,638 / 2,963 |

| macOS (`macos-latest`) | horon | jcode | Claude Code | Codex CLI | OpenCode | pi | oh-my-pi (omp) | oh-my-openagent (omo) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| One-shot prompt time | 54.4 ms | 508.7 ms | 309.6 ms | 578.2 ms | 2.88 s | 525.2 ms | 1.82 s | 8.77 s |
| Skill invocation time | 64.4 ms | 376.3 ms | 319.0 ms | 866.7 ms | 3.35 s | 838.8 ms | 1.81 s | 8.11 s |
| MCP tool call time | 109.3 ms | 408.1 ms | 373.5 ms | 743.2 ms | 3.12 s | 674.3 ms | 3.32 s | 8.46 s |
| One-shot prompt memory | 30.7 MB | 40.8 MB | 141.2 MB | 156.5 MB | 594.8 MB | 138.3 MB | 367.9 MB | 462.0 MB |
| Memory per additional session | 163.0 KB | 165.1 KB | 138.8 MB | 117.1 MB | 13.5 MB | 160.6 MB | 299.7 MB | 379.7 MB |
| Install size | 81.9 MB | 170.6 MB | 679.7 MB | 388.5 MB | 364.3 MB | 125.4 MB | 334.5 MB | 667.5 MB |
| First model request, body / tool catalog bytes | 4,652 / 1,914 | 2,637 / 1,101 | 50,268 / 32,276 | 37,564 / 16,738 | 2,659 / 0 | 5,609 / 2,841 | 34,150 / 20,152 | 31,688 / 2,963 |

| Windows (`windows-latest`) | horon | jcode | Claude Code | Codex CLI | OpenCode | pi | oh-my-pi (omp) | oh-my-openagent (omo) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| One-shot prompt time | 75.3 ms | 124.0 ms | 483.7 ms | 1.56 s | 3.79 s | 461.3 ms | 1.68 s | 12.35 s |
| Skill invocation time | 79.1 ms | 152.1 ms | 369.3 ms | 1.68 s | 3.60 s | 475.7 ms | 2.47 s | 11.31 s |
| MCP tool call time | 97.9 ms | 261.6 ms | 411.6 ms | 596.3 ms | 2.76 s | 510.4 ms | 3.67 s | 11.55 s |
| One-shot prompt memory | 34.8 MB | 36.8 MB | 198.4 MB | 267.1 MB | 782.0 MB | 134.9 MB | 326.7 MB | 569.3 MB |
| Memory per additional session | 75.8 KB | 90.6 KB | 128.6 MB | 122.8 MB | 5.2 MB | 105.7 MB | 359.4 MB | 488.6 MB |
| Install size | 106.5 MB | 169.5 MB | 657.3 MB | 515.1 MB | 639.1 MB | 125.4 MB | 365.5 MB | 626.7 MB |
| First model request, body / tool catalog bytes | 4,731 / 1,914 | 2,727 / 1,104 | 54,365 / 36,246 | 39,233 / 17,903 | 2,659 / 0 | 5,618 / 2,841 | 34,175 / 20,141 | 31,847 / 2,963 |

[Run](https://github.com/horon-ai/agent/actions/runs/52887218068)

<!-- bench-summary:end -->

These are single-commit CI samples, not a guarantee. The full tables for eight tools, the TUI suite, the measurement method and what the numbers do not say are in [agent.horon.ai/reference/performance/results](https://agent.horon.ai/reference/performance/results) and [agent.horon.ai/reference/performance/benchmark](https://agent.horon.ai/reference/performance/benchmark).

## Configuration defaults

<details>
<summary>All defaults</summary>

| Setting | Default | Other values |
| --- | --- | --- |
| Tool profile (`--tool-profile`, `[tools] profile`) | `core` | `full`, `acp`, `minimal`, `none` |
| `[acp] profile` | `standard` | `extended`, `full` |
| `[tools] ask_policy` | `recommended` | `error` |
| `[tools] bash_pty` | `auto` | `off`, `always` |
| `[tools] edit_diagnostics` | `running` | `start`, `off` |
| `[sandbox] enabled` | `false` | `true` lets commands and file tools change only the workspace ([details](https://agent.horon.ai/reference/safety/security#sandbox-for-commands)) |
| `[tools] bash_direnv` | `false` | `true` imports new variables from approved direnv files in a trusted workspace |
| `[tools] output_column_cap` | `0` (disabled) | Positive Unicode character count per text preview line |
| `[features] turn_recovery` | `conservative` | `aggressive`, `off` |
| `[agents] swarm_child_runtime_secs`, `swarm_child_request_limit` | `0` (disabled) | Positive elapsed seconds or model request count per spawned child |
| `[agents] swarm_child_request_notice`, `swarm_max_spawn_effort` | `true`, unset | Turn off the final-request notice or set a maximum reasoning effort at spawn |
| `[storage] sync` | `full` (power-loss durable) | `fast` |
| `[server] idle_hibernation_secs` | `1800` | `0` disables |
| `[persona] active` | unset (built-in `horon`) | a global persona id from `~/.horon/personas/` |
| Update check on `serve` | not run | `--no-update` skips it everywhere |

</details>

[`AGENTS.md`](AGENTS.md) carries the complete set of defaults that are part of the contract.

## Documentation

Documentation comes in two sets. The developer reference is the Reference tab of [agent.horon.ai](https://agent.horon.ai), written in English and Korean in [packages/docs-site](packages/docs-site); its guide pages are English. The agent's own documentation is the English [docs/](docs/README.md) folder, compiled into the binary, where the `horon` tool searches it and `read horon://<page>` reads it (`horon://tools.md`).

| Topic | Read |
| --- | --- |
| Documentation site (`agent.horon.ai`) | [https://agent.horon.ai](https://agent.horon.ai) |
| Documentation site source | [packages/docs-site](packages/docs-site) |
| Index and fixed requirements | [agent.horon.ai/reference](https://agent.horon.ai/reference) |
| Design principles | [PHILOSOPHY.md](PHILOSOPHY.md) |
| Terminal client and its user files | [agent.horon.ai/reference/runtime/tui](https://agent.horon.ai/reference/runtime/tui) |
| Model endpoints and API keys | [agent.horon.ai/reference/provider/model](https://agent.horon.ai/reference/provider/model) |
| Editors and ACP | [agent.horon.ai/reference/protocol/acp](https://agent.horon.ai/reference/protocol/acp) |
| Host programs over stdio RPC | [agent.horon.ai/reference/protocol/rpc](https://agent.horon.ai/reference/protocol/rpc) |
| Harness API for SDKs | [agent.horon.ai/reference/protocol/harness-api](https://agent.horon.ai/reference/protocol/harness-api) |
| Tools, approvals, edit safety | [agent.horon.ai/reference/runtime/tools](https://agent.horon.ai/reference/runtime/tools) |
| Turns, recovery, `--resume` | [agent.horon.ai/reference/runtime/turns](https://agent.horon.ai/reference/runtime/turns) |
| Release install and Linux servers | [agent.horon.ai/reference/release/install](https://agent.horon.ai/reference/release/install) |
| Performance method and results | [agent.horon.ai/reference/performance/benchmark](https://agent.horon.ai/reference/performance/benchmark) |

## Contributing

Read [`AGENTS.md`](AGENTS.md) first; it is the governing contract. Three requirements hold for every change: no terminal UI in the agent binary `horon-agent`, with TUI mode living in the TUI binary `horon-tui`; ACP v1 and v2 both served; and no measured performance regression against the recorded baseline.

- Branch from `dev` and open the pull request against `dev`; `main` changes through release pull requests. Every pull request must link a real issue in this repository (`Closes #123`); the `Require Linked Issue` check enforces it.
- GitHub Actions owns full workspace verification, and every PR must finish with zero warnings (`python3 scripts/ci/run_warnings.py <run-id>`). Per the CI-first rules in `AGENTS.md`, agent sessions run only single-crate checks (`cargo check --locked -p <crate>`) or doc gates locally:

  ```sh
  python3 scripts/ci/check_docs_links.py
  python3 scripts/ci/check_docs_pairs.py
  python3 scripts/ci/sync_docs_site.py --check
  ```

- For full manual CI parity on a dedicated build host, `scripts/ci/check_all.sh` runs the Format and Quality Guardrails steps alongside `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, and `cargo test --workspace`.

- Performance claims come from the benchmark workflows on GitHub Actions, never from a developer machine.

## License

[MIT](LICENSE). Copyright 2025 Jeremy Huang and 2026 horon-ai.
