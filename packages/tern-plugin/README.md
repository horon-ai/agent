# Horon for Tern

Install [Horon](../../README.md#install) with its terminal client and configure a model provider first. Check that `horon --version` works in Tern. From this checkout run

```sh
tern plugin install ./packages/tern-plugin
```

Tern loads the plugin on install or the next launch. It adds **Horon** under Settings → Agents → Custom agents and leaves your default agent alone. Select it as the default to use New agent block. Open a **new shell** for command interception. Existing shells keep their environment.

A new chat shows the [Horon](https://horon.ai) wordmark and the running version. The dotted sky clears when you send the first message. Horon's tabs, pane rows and parked cards carry the owl eye of horon.ai in place of the icon Tern gives every agent. Settings → Agents → Chat controls folding and edit layout. Use Tern 1.0.3+ and Python 3.11+ for all features. Without Python the launcher runs `horon acp` directly and skips the additional presentation features.

| In Tern | From a shell | Result |
|---|---|---|
| Horon: New chat | `horon`, `horon-tui`, `horon-agent`, `hrn` or `tern acp horon` | Start native chat in the working directory |
| Horon: Ask in a new chat | `tern acp horon --prompt 'Explain this project'` | Send the first prompt |
| Horon: Browse sessions | `horon --resume` | Choose a saved conversation |
| Horon: Continue last session | `horon --continue` | Reopen the latest conversation in this directory |
| Horon: Open terminal | `tern plain horon` or `TERN_TSP=0 horon` | Run the Horon terminal client with its normal keys and terminal I/O |
| Shell command | `horon run 'Summarize the repository'` | Run once and keep the CLI exit status |

Use `horon --resume ID`, `horon --model MODEL` and `horon --add-dir PATH` in a new integrated shell. For an explicit launch with more chat options use `tern acp horon --mode ask-commands --model MODEL`. Tern handles chat rendering, file attachments, permission cards, cancellation and reconnecting to saved sessions. Horon's [ACP adapter](../docs-site/reference/protocol/acp.mdx) runs over standard input and output. Type `/` for the [commands](#commands). The adapter uses the configured Horon provider, `[acp]` tool profile and `[tools] approval_mode`. Set `approval_mode = "write"` under `[tools]` to ask before running commands or writing files. The plugin never grants permissions. Interrupt a running turn with Esc. After closing a chat use the session list to reopen it.

## Commands

`/` lists Horon's commands, each with its own icon. Type part of a name to narrow the list, or send `/commands` to pick from all of them.

- `/switch`, `/effort` and other commands with fixed values list every value under the name. Pick a row, then press Enter again to send it.
- Send the bare name to choose the value in a form instead.
- Second values are listed under the name too: `/irc` shows `irc policy ask`, and `/persona` shows `persona use` with each persona. Tern closes the menu at the first space, so pick the row before typing one. If you send `/irc policy` or `/subagents set` as it is, a form asks for each value still missing.
- `/skill:` lists your skills. Tern shows 50 rows at a time, so type part of a name or send `/skills` to pick from all of them. Write the request after the name, as in `/skill:review the last commit`. A bare `/review-notes` also works when no command has that name.
- Command files and installed packages' commands are listed too.
- `/settings`, `/keys`, `/voice` and other terminal screens answer with the command that opens this session in the terminal.
- `/agent_models` is Horon's own `/agents`. Tern uses that name for running subagents.

Tern's own commands, such as `/model` and `/new`, have icons in the full list and Tern's slash once you narrow it.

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
| Usage | Turn tokens, context usage and cost when reported or priced. |
| Images | The bridge shows inline tool images and previews PNG, JPEG or WebP files up to 8 MiB saved by `generate_image` in Horon's `generated-images` directory. If a file is unavailable, its path stays in the tool result. |

## Progress and usage

- Click a child above the composer or select it from `/agents` to see its assignment, tool calls with their results, and answers. Its card names the command or file it is on. Esc returns to the parent. Swarm workers show the same way, including workers a worker starts.
- A background child leaves a line in the chat when it finishes, fails or stops, and Horon's own reply to that result follows it.
- Child tool input, results and answers are redacted and shortened before they reach Tern. A daemon older than the plugin may only report tool names and the final answer.
- The bridge requests `extended` events. An explicit `[acp] profile` or environment setting takes priority. On Python 3.11+, unless `[acp] tool_profile` names a profile other than the generated `acp`, the plugin asks a new daemon for the terminal tool profile, which includes `task`. An existing daemon keeps its tools and explicit restrictions such as `minimal` still apply.
- With a Magpie profile the bridge reads today's matching session records and provider quota windows. Choose **Edit widgets** in the palette to add Horon usage. Accounts remain separate. To show Magpie limits for another profile, set `HORON_TERN_QUOTA_PROVIDER` to the provider ID.
- For other models, matching local Horon catalog rates provide an estimated USD cost for this connection. This can differ from the invoice. Missing usage or prices leave the cost blank.

## Troubleshooting and removal

- Check `tern plugin list` and Settings → Plugins. For a missing model configure a provider in Horon. If the ID `horon` already belongs to a different command, rename it under Custom agents first. A compatible existing entry keeps its arguments and environment.
- Install the plugin on the host running Horon. In new Tern panes the plugin sets `HORON_TERN_CHAT=1` so a matching `horon-tui` binary can also start chat by absolute path, with `--cwd`, `--session ID`, `--resume` or `--add-dir`. Older binaries need the shell launchers. Use `tern acp horon` in existing shells. Pipes, TUI-only options, screen, Zellij and tmux without `@tern-tsp` keep the original command. If native surfaces are disabled, use `tern plain horon`. Failed prompts are never retried automatically.
- Tern's omp links, managed omp installation, Carly backend and omp-specific transcript features remain specific to omp. Horon does not advertise ACP session forking. Use terminal mode for Horon-specific interactive commands.
- Remove the plugin's Horon entry under Custom agents after `tern plugin remove horon` so it no longer points to the removed launcher. Open a fresh shell. This keeps saved Horon sessions and provider settings.

## Development

`icon.css` embeds `icons/tile.svg` and `icons/horon.svg`. After changing either, encode it again, and `make test` compares them. After changing the Rust sky generator, run `make sky` to rebuild `sky-dots.css`. Tern draws the dot field, stars and horizon for each pane. `wordmark.css` contains the six original vector paths from the site's hero heading. The theme sets the ink.

Run `tern plugin link ./packages/tern-plugin` for live edits and `tern plugin unlink horon` to stop. Tern installs this directory directly. No compilation or service is required at runtime. In this directory `make check` runs Luau compilation, type checking against `tern plugin types`, ShellCheck, isolated installation and pseudo-terminal tests. It requires Tern, Luau, luau-lsp, ShellCheck, make and Python 3.10+ on Unix. `make smoke` also needs Horon and a desktop session. It opens an isolated Tern test window and uses a local test provider.
