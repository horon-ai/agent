# Editors (ACP)

`horon acp` speaks the Agent Client Protocol on stdio, versions 1 and 2, and answers `initialize` with the highest version both sides support.

## Register Horon

Give the editor the command and the argument `acp`. Zed (`settings.json`):

```json
{
  "agent_servers": {
    "horon": { "type": "custom", "command": "/absolute/path/to/horon", "args": ["acp"] }
  }
}
```

JetBrains, Neovim and VS Code ACP plugins take the same two values. Authentication checks that a `[providers.<name>]` profile can call models; add one with `horon provider add` first ([providers.md](providers.md)). There is no login command for the editor to run. Add `-m <model>` or `--provider-profile <name>` to the arguments to choose the model of new sessions.

## Tern

- `horon install-release` and `horon update` automatically register or repair `horon` (`args: ["acp"]`) in Tern's `settings.json` (`agents.custom`) unless `HORON_NO_TERN`, `HORON_NO_SETUP`, or `CI` is set.
- Inside Tern (`TERM_PROGRAM=tern`, `TERN_PANE`, `TERN_WINDOW_PANE`, or `TMUX` with `@tern-tsp`), bare `horon` and interactive `horon-tui` hand off directly to `tern acp horon` — plugin-free and without Python, even in existing shells.
- Opt-outs honored automatically: `HORON_NO_TERN=1`, `HORON_NO_TUI=1`, `TERN_TSP=0`, `tern plain horon`, pipes, TUI-only flags, `STY`, `ZELLIJ`, `TMUX` without `@tern-tsp`, and Tern `settings.json` (`native_surfaces: false`, `agents.auto_acp: false`, `"horon"` in `agents.keep_tui`).
- When `clientInfo.name == "tern"`, `horon acp` handles Tern presentation natively in Rust: tool cards, plans/todos, verdicts, metered USD spend, live subagent and swarm-worker cards (redacted bounded feeds, including workers started by workers), generated image previews up to 8 MiB, deferred `[tools] profile` inheritance (so `task` stays available while `[acp] tool_profile` is `acp`), cold-daemon model catalog warm-up, and the shared `/` slash command catalog (fixed values, skills, command files, package commands, elicitation forms, `/commands`, and `/agent_models`).
- The optional `packages/tern-plugin` adds visual dawn/wordmark styling, horon.ai owl-eye tab/pane/parked-card icons, slash-menu icon placement, command-palette shortcuts, the Magpie quota widget (Python 3.11+), and fallback shims for older Horon binaries.

## Paseo

An existing Paseo installation can also run Horon as a custom ACP provider. See [Paseo registration](install.md#register-with-paseo-and-tern) for the release installer's behavior and opt-out.

## What the editor controls

| Option | Values |
| --- | --- |
| `mode` | `default` (follow `approval_mode`), `ask-commands` (ask before shell, network and file changes), `auto` (no asking) |
| `model` | Models the profile offers |
| `reasoning_effort` | The effort ladder |

Permission answers: `allow-once`, `allow-always` (this tool, this session), `reject-once`, `reject-always` (this tool, this session); version 2 adds `allow-path` and `allow-folder` scoped grants.

## Defaults for editor sessions

- Tool profile `acp` (`[acp] tool_profile`): every allowed tool is sent eagerly, no `toolbox` list.
- Tern inherits the terminal's `[tools] profile` natively while `[acp] tool_profile` is `acp` (so `task` is included without Python) and renders tool cards, live subagent/swarm-worker cards, and the shared `/` command catalog directly from `horon acp`.
- `[acp] profile = standard` controls the extra surfaces; `extended` and `full` add more.
- The editor's open buffers are read instead of the disk copy when the editor serves the file; foreground non-PTY `bash` calls can run in the editor's terminal.
- An editor may acknowledge `fs/write_text_file` with `{}` or with `null` as CodeCompanion does. A write error still fails the tool. A file read must return an object with the content.
- The editor may pass its own MCP servers per session.

## Limits

| Case | Result |
| --- | --- |
| A non-null `systemPrompt` | Rejected with `-32602`; omit it or send `null` |
| `logout` on a version 1 connection | Not supported |
| The daemon stopped while the editor was open | The running prompt fails; the next prompt starts it again and continues the session |
| An endpoint without streaming | The answer appears all at once |
| `session/delete` on a busy or attached session | Refused; close it first |
