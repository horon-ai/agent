# Horon for Tern

Install [Horon](../../README.md#install) and configure a model provider first. Native Tern structured chat works **without installing this plugin** and with **no Python required**: `horon install-release` and `horon update` automatically register or repair `horon` (`args: ["acp"]`) in Tern's `settings.json` (`agents.custom`) unless `HORON_NO_TERN`, `HORON_NO_SETUP`, or `CI` is set, and running bare `horon` or interactive `horon-tui` inside Tern hands off straight to `tern acp horon`, even in existing shells.

Install this optional plugin only if you want its extra Tern UI and shortcuts. Check that `horon --version` works in Tern, then run:

```sh
tern plugin install ./packages/tern-plugin
```

What the optional plugin adds on top of built-in native Tern chat:

- **Visual styling and icons**: the [Horon](https://horon.ai) wordmark and dotted dawn (`wordmark.css`, `sky.css`, which clear on the first message), the horon.ai owl-eye icon on Horon's tabs, pane rows, and parked cards (`icon.css`, `window.luau`), and slash-menu icons (`commands.css`).
- **Tern command-palette shortcuts**: `Horon: New chat`, `Horon: Ask in a new chat`, `Horon: Browse sessions`, `Horon: Continue last session`, and `Horon: Open terminal`.
- **Magpie subscription quota widget**: exposes `quota/status` (`HORON_TERN_QUOTA_PROVIDER`) for Tern's usage widget (requires Python 3.11+).
- **Legacy Horon compatibility**: fallback Python presentation bridge and shell shims for older Horon binaries (plus `--effort` forwarding in `launch.sh`).

Tern loads the plugin on install or the next launch. It keeps your default agent unchanged; select **Horon** under Settings → Agents → Custom agents if you want New agent block to open Horon by default. Settings → Agents → Chat controls folding and edit layout. Use Tern 1.0.3+ for all native chat surfaces; Python 3.11+ is needed only for the optional Magpie quota widget or legacy Horon binaries.

| In Tern (with plugin) | From a shell (plugin-free) | Result |
|---|---|---|
| Horon: New chat | `horon`, `horon-tui`, `horon-agent`, `hrn` or `tern acp horon` | Start native chat in the working directory |
| Horon: Ask in a new chat | `tern acp horon --prompt 'Explain this project'` | Send the first prompt |
| Horon: Browse sessions | `horon --resume` | Choose a saved conversation |
| Horon: Continue last session | `horon --continue` | Reopen the latest conversation in this directory |
| Horon: Open terminal | `HORON_NO_TERN=1 horon`, `tern plain horon` or `TERN_TSP=0 horon` | Run the Horon terminal client with its normal keys and terminal I/O |
| Shell command | `horon run 'Summarize the repository'` | Run once and keep the CLI exit status |

Use `horon --resume ID`, `horon --model MODEL` and `horon --add-dir PATH` in any integrated Tern shell (the plugin's shell shim also forwards `--effort` in a new shell). For an explicit launch with more chat options use `tern acp horon --mode ask-commands --model MODEL`. Tern handles chat rendering, file attachments, permission cards, cancellation and reconnecting to saved sessions. Horon's [ACP adapter](../docs-site/reference/protocol/acp.mdx) runs over standard input and output. Type `/` for the [commands](#commands). The adapter uses the configured Horon provider, `[acp]` tool profile (inheriting `[tools] profile` when left at the default `acp`), and `[tools] approval_mode`. Set `approval_mode = "write"` under `[tools]` to ask before running commands or writing files. Neither the adapter nor the plugin auto-approves tool calls. Interrupt a running turn with Esc. After closing a chat use the session list to reopen it.

## Commands

`/` lists Horon's shared slash command catalog natively from `horon acp`, with icons placed in Tern's icon slot when the plugin's `commands.css` is loaded. Type part of a name to narrow the list, or send `/commands` to pick from all of them.

- `/switch`, `/effort` and other commands with fixed values list every value under the name. Pick a row, then press Enter again to send it.
- Send the bare name to choose the value in a form instead.
- Second values are listed under the name too: `/irc` shows `irc policy ask`, and `/persona` shows `persona use` with each persona. Tern closes the menu at the first space, so pick the row before typing one. If you send `/irc policy` or `/subagents set` as it is, a form asks for each value still missing.
- `/skill:` lists your skills. Tern shows 50 rows at a time, so type part of a name or send `/skills` to pick from all of them. Write the request after the name, as in `/skill:review the last commit`. A bare `/review-notes` also works when no command has that name.
- Command files and installed packages' commands are listed too.
- `/settings`, `/keys`, `/voice` and other terminal screens answer with the command that opens this session in the terminal.
- `/agent_models` is Horon's own `/agents`. Tern uses that name for running subagents.

Tern's own commands, such as `/model` and `/new`, have icons in the full list and Tern's slash once you narrow it.

## What appears in chat

When Tern connects (`clientInfo.name == "tern"`), `horon acp` handles all Tern presentation natively in Rust. It adapts only the display copy sent to Tern; tool execution, model inputs and stored conversations keep the original data. When the optional plugin's `acp.py` wrapper is installed, it negotiates `nativePresentation: true` and passes current Horon frames straight through, only serving the optional Magpie `quota/status` widget (and falling back to Python-side presentation only for older Horon binaries).

| Element | Presentation in Tern |
|---|---|
| Conversation, thinking, attachments, permissions | Tern renders Markdown, code, folded thoughts, attachment chips and approval controls. |
| Shell | Intent, command, output and status appear separately, with the exit code when reported on failure. |
| Files and directories | Horon maps line ranges, strips edit anchors from numbered code and preserves nested paths. |
| Search | Matches and context group by file. File searches list paths and location searches link to the matched files and lines. |
| Writes and edits | Tern builds diffs and counts from the supplied changes. Replay never guesses a missing original from disk. |
| Tasks and questions | Tern shows plans, checklists, human selections, verdicts and delegated work. Automatic selections keep their explanatory text. |
| Web, external tools and batches | Search summaries include linked sources. MCP calls identify the server and tool. Batches and tools without a dedicated renderer use the generic card. |
| Usage | Turn tokens, context usage and metered USD cost when reported or priced. |
| Images | Horon shows inline tool images and previews PNG, JPEG or WebP files up to 8 MiB saved by `generate_image` in Horon's `generated-images` directory. If a file is unavailable, its path stays in the tool result. |

## Progress and usage

- Click a child above the composer or select it from `/agents` to see its assignment, tool calls with their results, and answers. Its card names the command or file it is on. Esc returns to the parent. Swarm workers show the same way, including workers a worker starts.
- A background child leaves a line in the chat when it finishes, fails or stops, and Horon's own reply to that result follows it.
- Child tool input, results and answers are redacted and shortened before they reach Tern. An older daemon may only report tool names and the final answer.
- `horon acp` natively applies deferred `[tools] profile` inheritance for Tern when `[acp] tool_profile` stays at the default `acp` (so `task` is available without Python), warms up the model catalog on a cold daemon, and streams live child and swarm progress. Explicit `[acp] profile`, `[acp] tool_profile` (such as `minimal`), or environment settings take priority, and an already-running daemon keeps its tools.
- With the optional plugin installed on Python 3.11+ and a Magpie profile, `acp.py` reads today's matching session records and provider quota windows (`quota/status`). Choose **Edit widgets** in the palette to add Horon usage. Accounts remain separate. To show Magpie limits for another profile, set `HORON_TERN_QUOTA_PROVIDER` to the provider ID.
- For other models, `horon acp` computes an estimated USD cost for this connection from matching local Horon catalog rates. This can differ from the invoice. Missing usage or prices leave the cost blank.

## Troubleshooting and removal

- `horon install-release` and `horon update` register `horon` in Tern's `settings.json` (`agents.custom`) automatically unless `HORON_NO_TERN`, `HORON_NO_SETUP`, or `CI` is set. If using the optional plugin, also check `tern plugin list` and Settings → Plugins. For a missing model configure a provider in Horon. If the ID `horon` already belongs to a different command, rename it under Custom agents first. A compatible existing entry keeps its arguments and environment.
- Install Horon (and the optional plugin, if used) on the host running Horon. Inside Tern (`TERM_PROGRAM=tern`, `TERN_PANE`, `TERN_WINDOW_PANE`, or `TMUX` with `@tern-tsp`), bare `horon` and interactive `horon-tui` (including absolute paths, with `--cwd`, `--session ID`, `--resume`, `--continue`, `--model`, or `--add-dir`) hand off directly to `tern acp horon` even in existing shells. Older Horon binaries need the plugin's shell shims or `tern acp horon`.
- Opt-outs honored automatically (falling back to the terminal UI or headless mode): `HORON_NO_TERN=1`, `HORON_NO_TUI=1`, `TERN_TSP=0`, `tern plain horon`, pipes, TUI-only options, `STY` (screen), `ZELLIJ`, `TMUX` without `@tern-tsp`, and Tern `settings.json` (`native_surfaces: false`, `agents.auto_acp: false`, or `"horon"` in `agents.keep_tui`). Failed prompts are never retried automatically.
- Tern's omp links, managed omp installation, Carly backend and omp-specific transcript features remain specific to omp. Horon does not advertise ACP session forking. Use terminal mode for Horon-specific interactive commands.
- After `tern plugin remove horon`, running `horon`, `horon-tui`, `horon install-release`, or `horon update` automatically detects and repairs a dangling plugin launcher entry in Tern's `settings.json` back to `horon` (`args: ["acp"]`), so plugin-free native chat continues to work. Open a fresh shell to clear the plugin's PATH shims. Remove the `horon` entry under Custom agents only if you no longer want Horon in Tern. Saved Horon sessions and provider settings are kept.

## Development

`icon.css` embeds `icons/tile.svg` and `icons/horon.svg`. After changing either, encode it again, and `make test` compares them. After changing the Rust sky generator, run `make sky` to rebuild `sky-dots.css`. Tern draws the dot field, stars and horizon for each pane. `wordmark.css` contains the six original vector paths from the site's hero heading. The theme sets the ink.

Run `tern plugin link ./packages/tern-plugin` for live edits and `tern plugin unlink horon` to stop. Tern installs this directory directly. No compilation or service is required at runtime. In this directory `make check` runs Luau compilation, type checking against `tern plugin types`, ShellCheck, isolated installation and pseudo-terminal tests. It requires Tern, Luau, luau-lsp, ShellCheck, make and Python 3.10+ on Unix. `make smoke` also needs Horon and a desktop session. It opens an isolated Tern test window and uses a local test provider.
