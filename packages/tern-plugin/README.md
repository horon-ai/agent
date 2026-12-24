# Horon Agent for Tern

Install [Horon](../../README.md#install) with its terminal client and configure a model provider first. Check that `horon --version` works in Tern. From this checkout run

```sh
tern plugin install ./packages/tern-plugin
```

Tern loads the plugin on install or the next launch. It adds **Horon Agent** under Settings → Agents → Custom agents and leaves your default agent alone. Select it as the default to use New agent block. Open a **new shell** for command interception. Existing shells keep their environment.

The first screen shows Horon Agent and Tern's composer. After the first message, Tern displays Markdown, code, tool cards and file changes. Settings → Agents → Chat controls folding and edit layout. With Python 3.8+ the plugin reads Horon's ACP events, including saved turns, to show command intent, exit codes, searches and delegated tasks. Without Python it runs `horon acp` directly. The first model list may then contain only the current model and some cards show less detail.

| In Tern | From a shell | Result |
|---|---|---|
| Horon: New chat | `horon`, `horon-tui`, `horon-agent`, `hrn` or `tern acp horon` | Start native chat in the working directory |
| Horon: Ask in a new chat | `tern acp horon --prompt 'Explain this project'` | Send the first prompt |
| Horon: Browse sessions | `horon --resume` | Choose a saved conversation |
| Horon: Continue last session | `horon --continue` | Reopen the latest conversation in this directory |
| Horon: Open terminal | `tern plain horon` or `TERN_TSP=0 horon` | Run the Horon terminal client with its normal keys and terminal I/O |
| Shell command | `horon run 'Summarize the repository'` | Run once and keep the CLI exit status |

Use `horon --resume ID`, `horon --model MODEL` and `horon --add-dir PATH` in a new integrated shell. For an explicit launch with more chat options use `tern acp horon --mode ask-commands --model MODEL`. Tern handles chat rendering, file attachments, permission cards, cancellation and reconnecting to saved sessions. Horon's [ACP adapter](../docs-site/reference/protocol/acp.mdx) runs over standard input and output. Choose a model or effort in chat with `/model`, `/models` or `/effort`. The adapter uses the configured Horon provider, `[acp]` tool profile and `[tools] approval_mode`. Set `approval_mode = "write"` under `[tools]` to ask before running commands or writing files. The plugin never grants permissions. Interrupt a running turn with Esc. After closing a chat use the session list to reopen it.

## What appears in chat

The Python bridge interprets Horon's ACP events as they arrive. It adapts only the copy sent to Tern. Tool execution, model inputs and stored conversations keep the original data.

| Element | Presentation in Tern |
|---|---|
| Conversation, thinking, attachments, permissions | Tern renders Markdown, code, folded thoughts, attachment chips and approval controls. |
| Shell | Intent, command, output and status appear separately, with the exit code when reported on failure. |
| Files and directories | The bridge maps line ranges, strips edit anchors from numbered code and preserves nested paths. |
| Search | Matches and context group by file. File searches list paths and location searches link to the matched files and lines. |
| Writes and edits | Tern builds diffs and counts from the supplied changes. Replay never guesses a missing original from disk. |
| Tasks and questions | Tern shows plans, checklists, human selections and delegated work. Automatic selections keep their explanatory text. |
| Web, external tools and batches | Search summaries include linked sources. MCP calls identify the server and tool. Batches and tools without a dedicated renderer use the generic card. |
| Usage | Tern gets reported turn tokens and context usage. The bridge never estimates cost or subscription balance. |

The running daemon and `[acp] tool_profile` determine available tools. The default `acp` list excludes web search and `task`. Horon's standard ACP stream does not include omp's live child transcripts, private widgets or billing data. When image generation sends only a path, the bridge shows it without reading local files.

## Troubleshooting and removal

- Check `tern plugin list` and Settings → Plugins. For a missing model configure a provider in Horon. If the ID `horon` already belongs to a different command, rename it under Custom agents first. A compatible existing entry keeps its arguments and environment.
- Install the plugin on the host running Horon. In new Tern panes the plugin sets `HORON_TERN_CHAT=1` so a matching `horon-tui` binary can also start chat by absolute path, with `--cwd`, `--session ID`, `--resume` or `--add-dir`. Older binaries need the shell launchers. Use `tern acp horon` in existing shells. Pipes, TUI-only options, screen, Zellij and tmux without `@tern-tsp` keep the original command. If native surfaces are disabled, use `tern plain horon`. Failed prompts are never retried automatically.
- Tern's omp links, managed omp installation, Carly backend and omp-specific transcript features remain specific to omp. Horon does not advertise ACP session forking. Use terminal mode for Horon-specific interactive commands.
- Remove the plugin's Horon Agent entry under Custom agents after `tern plugin remove horon` so it no longer points to the removed launcher. Open a fresh shell. This keeps saved Horon sessions and provider settings.

## Development

Run `tern plugin link ./packages/tern-plugin` for live edits and `tern plugin unlink horon` to stop. Tern installs this directory directly. No compilation or service is required at runtime. In this directory `make check` runs Luau compilation, type checking against `tern plugin types`, ShellCheck, isolated installation and pseudo-terminal tests. It requires Tern, Luau, luau-lsp, ShellCheck, make and Python 3.10+ on Unix. `make smoke` also needs Horon and a desktop session. It opens an isolated Tern test window and uses a local test provider.
