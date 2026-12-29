# Overview

Horon is a coding agent with two equal modes on one engine. In headless mode a program drives a session; in TUI mode a person does. Both use the same daemon, sessions, tools and configuration.

## Binaries

| Binary | Role | Needed |
| --- | --- | --- |
| `horon-agent` (also `horon`, `hrn`) | The agent: `serve`, `run`, `repl`, `api-bridge`, `acp`, `rpc` and maintenance commands. It never opens a full-screen UI. | Always |
| `horon-tui` | The terminal client, a client of the daemon through the SDK. | Only for TUI mode; not built for FreeBSD |

Both ship from the same release and are installed into the same version directory. `horon-agent --version` and `horon-tui --version` print the same tagged release version.

## Which mode starts

| You run | What happens |
| --- | --- |
| `horon` inside a Tern terminal pane, `HORON_NO_TERN` unset | Registers `horon` in Tern `settings.json` if needed and hands off directly to plugin-free native Tern structured chat (`src/cli/tern_handoff.rs`); set `HORON_NO_TERN=1` or run `tern plain horon` to use `horon-tui` instead |
| `horon` on a terminal, `horon-tui` beside the binary, `HORON_NO_TUI` unset | Starts the daemon if none is up, then replaces itself with `horon-tui` |
| `horon` with a pipe, `HORON_NO_TUI=1`, or no `horon-tui` | Starts nothing, prints which condition failed and how to fix it, exits `1` |
| `horon run "<message>"` | Runs one message in-process (no daemon), runs tools until the turn ends, exits |
| `horon repl` | A plain line prompt, no full-screen client |
| `horon serve` | The daemon only, on a Unix socket (named pipe on Windows) |
| `horon acp` / `horon rpc` / `horon api-bridge` | Adapters for editors, host programs and SDKs (see [editors.md](editors.md), [rpc.md](rpc.md), [harness-api.md](harness-api.md)) |

## The daemon

- The first `horon` starts `horon serve` detached (`setsid`); later clients connect to it. Killing a client never stops the daemon or other clients.
- The server exits after five minutes without clients, live sessions, background work or a waiting `/loop`. On `SIGTERM` or `SIGINT`, or when its terminal closes, it stops background commands and drains in-flight saves before exit.
- `horon update` installs immediately and leaves sessions connected. `horon server reload --when-idle` waits for clients and work to finish before switching versions. A plain `horon server reload` restarts the server immediately; an open client reconnects and continues the turn that was cut off. `horon server stop --force` stops it, and an open client starts it again.
- A session idle for `[server] idle_hibernation_secs` (default `1800`) drops its derived caches and any opt-in Python `eval` kernel; the next turn rebuilds the caches from memory and starts a fresh kernel if Python is used again.
- `horon run` needs no daemon; `task` runs independent child tasks in-process without starting one. If `swarm` needs a daemon, the first swarm request starts it.

## Model path

Each request goes straight to the endpoint of the active provider profile, over the wire its `type` names: Chat Completions, the Responses API, Anthropic Messages, or Gemini generateContent. There is no router process. With no profile configured, a model call stops before the network and names the missing `[providers.<name>]` table. See [providers.md](providers.md).

## Sessions

A session is an append-only event log at `<home>/sessions/<id>/events.jsonl`, with large payloads stored by content hash beside it. Compaction, rewind and archive append records; nothing deletes an original except `horon session delete`. See [sessions.md](sessions.md).

## Data home

`<home>` is `~/.horon`, or `HORON_HOME` when set. It holds `config.toml`, sessions, memory, installed packages, logs and release versions. See [configuration.md](configuration.md).
