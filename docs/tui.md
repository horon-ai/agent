# The terminal client

`horon` on a terminal opens `horon-tui`, a client of the daemon. Closing it, or closing its terminal window, leaves the daemon, the session and every other open client running.

Inside Tern (`TERM_PROGRAM=tern`, `TERN_PANE`, `TERN_WINDOW_PANE`, or `TMUX` with `@tern-tsp`), bare `horon` and interactive `horon-tui` open native structured chat directly via `tern acp horon` — plugin-free and without Python, even in existing shells (`horon install-release` and `horon update` register `horon` in Tern's `settings.json` automatically unless `HORON_NO_TERN`, `HORON_NO_SETUP`, or `CI` is set). Use `HORON_NO_TERN=1 horon`, `HORON_NO_TUI=1`, `tern plain horon`, `TERN_TSP=0 horon-tui`, or Tern `settings.json` (`native_surfaces: false`, `agents.auto_acp: false`, `"horon"` in `agents.keep_tui`) for the terminal controls below. In native chat `/` lists the shared slash command catalog with fixed values, skills and elicitation forms, and `/commands` opens all of them as one list. The optional `packages/tern-plugin` adds visual dawn/owl-eye icons, palette shortcuts and the Magpie quota widget.

## User files

| File | Purpose |
| --- | --- |
| `<home>/tui.toml` | Settings (`language`, `timezone`, `theme`, `symbols`, `appearance.colors`, status line, `transcript.mouse_scroll`, `transcript.charts`, ...) |
| `<home>/themes/<name>.json` | Colour themes. Built-ins are `dark`, `light`, `dracula`, `catppuccin`, `nord`, `gruvbox`, `tokyo-night`, `rose-pine`, `minimal`, `cyberpunk`, `ocean`, `retro`, `claude-code`, `gemini-cli`, `codex`; a user file cannot shadow a built-in name. The twenty core colour tokens are required; the optional surface tokens (`surface`, `surface_raised`, `card_running`, `card_error`, `card_waiting`, `dim`, `heading`, `link`, `code`, `diff_add_bg`, `diff_remove_bg`, `diff_add_emph`, `diff_remove_emph`, `syntax_keyword`, `syntax_string`, `syntax_number`, `syntax_comment`, `syntax_function`, `syntax_type`) are derived from them when left out, so older themes still load |
| `<home>/keybindings.toml` | Remapped keys |
| `<home>/commands/<name>.md`, `<cwd>/.horon/commands/<name>.md` | Your own slash commands (`$1`..`$9`, `$ARGUMENTS`) |

## Client and daemon settings

Use `/settings` to change the terminal client's preferences. In its list, `/` searches settings by name, pane, and metadata; `F1` opens details for the selected setting. On the `Theme` row, move through the pick list to preview each theme live without saving; `enter` saves it and `esc` or closing the screen restores the saved theme. Client settings belong to `tui.toml`.

The **Memory** tab is different: the daemon saves supported memory settings in `config.toml`, not in `tui.toml`. It exposes backend selection and grouped backend controls; choose a setting with Enter, edit it, then press Enter to save. An environment override can remain effective after a save, so check the effective value and its source. The **Daemon** tab shows effective values but does not edit them; press `r` to refresh it. See [configuration.md](configuration.md).

## Colours and glyphs

`appearance.colors` (`HORON_TUI_APPEARANCE_COLORS`) sets how many colours the terminal shows: `auto` (default), `truecolor`, `256`, `16` or `none`. `auto` reads the environment: a non-empty `NO_COLOR` gives `none`; `COLORTERM=truecolor` or `24bit`, `WT_SESSION`, or `TERM_PROGRAM` set to iTerm.app, WezTerm, ghostty, vscode or tern gives `truecolor`; `TERM=dumb` gives `none`; a `TERM` naming a 24-bit terminal (`xterm-ghostty`, `xterm-kitty`, `alacritty`, `foot`, `wezterm`, or containing `truecolor` or ending in `-direct`) gives `truecolor`, also over SSH; a `TERM` naming `256color` gives `256`; anything else gives `16`. At 256 colours the theme's RGB colours become palette entries and the tint behind running, failed and waiting calls is dropped; at 16 colours background faces are dropped and a selected row is reversed; `none` draws text attributes only. A colour a theme wrote as a palette index or `""` is kept at 256 colours.

`symbols` picks the glyph preset: `unicode` (default), `nerd` or `ascii`. The `ascii` preset draws ASCII only and spells arrow keys in key hints as `up/down`. Some Unicode marks, among them the card rail `▌`, are East Asian ambiguous width, so a terminal set to draw ambiguous characters wide (common in CJK locales) misaligns them; use `symbols = "ascii"` there.

## Herdr

In a local Herdr session, the TUI includes `herdr-plugin`. It builds a short `project/topic` title from an accepted prompt and local paths without an extra model call. A manual session name or saved label takes priority. The first detected work area stays with the session across resumes. While attached, the TUI publishes `area`, `name`, `session` and `pid` in `$HORON_HOME/herdr-plugin/work-area/<terminal>.json`. `--no-title` or `title.enabled = false` disables naming and area publication independently of status reports.

In herdr-core, a single-terminal tab with `herdr.tab` and `herdr.space` labels follows the session title. Rename the tab to take control and clear its name to resume automatic updates. The plugin checks the document version before writing and leaves split tabs and Ovis layouts alone. Original Herdr v0.9.5 has no version check for tab renames, so the TUI updates the window title and leaves its tab labels alone.

Run `horon` in a Herdr terminal. The TUI reports activity, approvals, questions, completion and failures automatically. Herdr decides when to show a notification or play a sound. In herdr-core, check the current state with `hc get <terminal-id>`. In the original Herdr, the TUI reports to the pane socket. Neither requires a Horon plugin.

To opt out, set `terminal.program_status = false` in `tui.toml` or `HORON_TUI_TERMINAL_PROGRAM_STATUS=false` for one launch. Ghostty and plain-terminal Tern (`TERM_PROGRAM=tern`) users can also opt in with `terminal.program_status = true`. The separate `terminal.progress` setting controls the terminal progress bar.

## Orca

Open a regular terminal pane in Orca and run `horon`. If Orca supplies its pane marker, the TUI reports status over OSC 7501 without an Orca plugin. This does not add native chat, an agent-picker entry, or Orca's session history. Use Horon's own `--continue` or `/resume` to reopen a session. To opt out, use the same `terminal.program_status` setting as for Herdr.

## Keys

| Keys | Action |
| --- | --- |
| `enter`, `alt+s` / `shift+enter`, `alt+enter`, `ctrl+j` | Send / new line. With `editor.submit_on_enter = false`, plain Enter inserts a newline. Use `alt+s` to send or reopen `/settings`. |
| `enter` during a turn | Steer: the message goes in now and the turn reads it after the running tool calls or when the model stops |
| `ctrl+q`, `ctrl+enter`, or a draft starting with `=>` | Queue a follow-up for when the turn ends; a `=>` numbered list queues one message per item |
| empty `enter` during a turn | Stop the turn and deliver the queued messages now |
| `esc` | Stop the running turn, and with it the command it waits for; queued messages go back to the editor. Without a turn, stop a running `!command` |
| `alt+up` | Take the newest queued message back into the editor |
| `ctrl+c` | Copy the mouse selection when there is one (in the `/session` panel, the panel's selection); otherwise cancel the turn, or leave when idle |
| `ctrl+d` | Leave when the draft is empty |
| `alt+r` | Continue the last failed turn |
| `shift+tab` | Next reasoning effort for this session (the status line changes at once) |
| `alt+p` / `ctrl+p` | Pick a model / cycle the shortlist |
| `alt+m` | Plan mode (read-only); needs `[tools] plan_mode = true` in `config.toml` ([safety.md](safety.md#plan-mode)) |
| `ctrl+t` | Show or hide reasoning |
| `alt+t` | Hide or show finished tool calls |
| `ctrl+o` | Expand or fold the selected tool result |
| `ctrl+l` | Redraw the screen |
| `ctrl+right` | Accept ghost draft suggestion when `editor.suggestions = true` |
| `ctrl+space`, `alt+v` | On-device `/voice` input / opt-in `/live` real-time voice mode |
| `alt+c`, `alt+l`, `alt+d`, `alt+k` | Copy newest code block, latest answer, draft, current line |
| `pageup`, `pagedown`, `shift+up`, `shift+down` | Scroll the transcript |
| `cmd+up`/`ctrl+home`, `cmd+down`/`ctrl+end` | Jump to the first message / back to the end |
| `alt+left`/`alt+b`, `alt+right`/`alt+f` | Move by word |
| `ctrl+r` / `ctrl+g` / `ctrl+v` | Search sent drafts / edit in `$EDITOR` / attach clipboard image at the caret |
| `tab` | Take the slash-menu selection or complete a path |
| `y` / `a` / `n` | Approve once / always / deny a parked tool call. A prompt that comes up while you type waits for a 0.6 s pause, and any non-control, non-whitespace printable character not bound to the prompt (including `/`, `@`, quotes, or digits on an approval) starts typing into the draft in Vim insert mode (suppressing slash/mention popups while a prompt is active). With a Korean input method on, `ㅛ` / `ㅁ` / `ㅜ` answer too, and shortcuts (including quit chords `ctrl+ㅊ` and `ctrl+ㅇ` while connecting) go by the key |

`/keys` lists the keys in force and ends with a footer pointing to `/keys <text>` and `keybindings.toml`. `/keys <text>` filters by key, action ID, or description and shows the action name `keybindings.toml` uses (`"app.submit" = ["enter", "ctrl+y"]`). Unknown action IDs in `keybindings.toml` receive prefix-scoped typo hints within their `app.` / `editor.` / `prompt.` scope.

### Vim keys

`editor.vim = true` in the TUI settings (or Editor > Vim keys in `/settings`) edits the draft with Vim's modes. The input box names the mode. Every key in the table above keeps working, and `enter` sends from every mode. A new draft starts in insert mode.

| Need | Keys |
| --- | --- |
| Leave insert mode; a second `esc` stops the running turn | `esc` |
| Move | `h j k l`, `w b e W B E`, `0 ^ $`, `gg G`, `{ }`, `%`, `f F t T ; ,`, each with a count |
| Change | `d c y < >` with a motion, a text object or doubled; `x X D C s S r J ~ p P` |
| Text objects | `iw aw iW aW`, `i" a"` and the same for `'` and a backtick, `i( a(` and the same for `[ { <`, each with a count (`2daw`, `d2i(`). Outside brackets the next pair is meant, `ci{` keeps bracket lines, and an object typed again grows a selection |
| Select | `v`, `V`, `o` to switch ends |
| Undo, redo, repeat | `u`, `ctrl+r`, `.` |
| Earlier drafts | `k` on the first line, `j` on the last line, `/` to search them |

## Slash commands

| Need | Command |
| --- | --- |
| Change model / presets | `/model [name]` or `/switch [name]`; `/modelpreset [list\|preview\|apply\|off\|save\|delete\|default]` |
| Effort / service tier | `/effort [level]`; `/fast [on\|off\|priority\|flex\|auto\|status]` (OpenAI Chat Completions / Responses) |
| Session details panel (id, session file, folder, model, messages, tokens) | `/session` (drag then `ctrl+c` copies a selection, `c` copies the whole report, `esc` closes it) |
| Delete this session and start a new one | `/session delete` |
| Resume a session | `/resume` lists main sessions only (opens after at most 150 ms while older previews fill in on a background thread). Use `/swarm` for swarm workers or `/resume <id>` to open a child directly. |
| Other sessions | `/new`, `/fork` (alias `/branch`), `/archived`, `/rename <title>`, `/pin`, `/unpin` |
| Context, trim, workspaces, observations | `/compact`, `/clear-context`, `/clear` (pane only: `/copy`, `/links` and `/note` still reach the messages), `/trim [status\|preview\|apply\|off]`, `/dirs [list\|add\|remove]`, `/observations [show\|on\|off\|clear]` |
| Goals, plan mode, loops | `/goal [budget objective]`, `/plan [status\|on\|off\|review\|approve\|reject]`, `/loop [10m] [x5] <prompt>` (`/loop` lists, `/loop stop [id]` ends; [turns.md](turns.md)) |
| Retry a failed turn | `/retry` |
| Install the latest release while keeping sessions connected. Restart the client to use the new TUI. | `/update` |
| Background work, children, subagent roles, IRC, todos, resources | `/jobs`, `/swarm`, `/subagents`, `/irc [status\|peers\|allow\|deny\|revoke\|policy]`, `/todo` (alias `/todos`), `/resources` (tool-spawned processes with CPU and resident memory) |
| Queue, artifacts, notes, links | `/queue` (edit, remove, or reorder queued follow-ups), `/artifact [id]` (list or open in `$VISUAL`/`$EDITOR`), `/note [action]`, `/links` |
| A side question that does not touch the session | `/side <question>` (alias `/btw`, supports `--at <id>`) |
| Copy, voice, session replay | `/copy [last\|code]`, `/voice`, `/live`, `/record [path]`, `/replay [path]` |
| Tokens | `/stats` |
| Review by a second agent that does not edit | `/review [focus]` for the changes in the working tree, `/review #12 [focus]` or `/review pr://12` for a pull request, `/review main.. [focus]` for the commits since `main` (any `a..b` works), `/review 1a2b3c4` for one commit; findings come with a priority and a verdict. They appear in the conversation when the reviewer is done, no turn starts, and your agent has them with your next message. `/autoreview on` starts one after each turn that changed files, and `[autoreview] enabled = true` does so in every session |
| Review and commit | `/diff [staged\|unstaged]`, `/commit <message>` |
| Export | `/export <path>` (offline HTML; `~/` is your home directory) |
| Skills, tools, MCP | `/skills`, `/tools`, `/mcp [probe <server>]` (shows `connected`, `connecting`, `not connected; /mcp probe <name> says why`, `enabled`, `disabled`, plus redacted `Not used: <path>: <reason>` lines for unreadable/malformed MCP files; `probe` reads the tool list without calling a tool) |
| Literal slash or local shell | `//text` sends literal `/text`; `!command` runs a local shell command and keeps output in the transcript; `!!command` runs it without keeping the command or its output. `esc` stops a running one, and both forms stop after 10 s (neither `!` form is sent to the model or daemon) |
| Language | `/language ui en` changes only the TUI; `/language reply ko` changes only generated replies; `/language status` checks both. Daemon commands `/plan`, `/memory`, `/trim`, `/loop`, `/goal`, and `/dirs` reply in the session reply language. |
| Help | `/help [command]`, `/settings` |
| Timezone | `/timezone [auto\|<IANA>\|status\|reset]` (alias `/tz`; bare opens the searchable picker; syncs with the daemon immediately, including `/goal` timestamps) |
| Change only the daemon session | `/tz session Asia/Seoul` to override, `/tz session clear` to use the global setting again. `/tz reset` saves `auto` globally. |
| Persona (name and voice) | `/persona` shows it; `/persona session <selector>` switches this session from the next turn, `/persona session reset` undoes it; `/persona use <id>` saves the default; `list`, `show`, `new`, `set`, `delete`, `validate` as in [persona.md](persona.md) |
| Leave | `/quit`, `/exit`; the shell then shows `Resume this session with` and `horon --resume <id>` for a session that has messages |

Built-in command aliases: `/branch` → `/fork`, `/btw` → `/side`, `/todos` → `/todo`, and `/tz` → `/timezone`.

A skill runs with `/<name> <task>` or `/skill:<name> <task>`. A draft can carry several skills, anywhere in it: `/skill:` typed anywhere opens the skill list, and the chosen skill is written where it was typed and drawn there as a `✦skill:name` block (`backspace` right after it removes the whole block). Sending moves every listed address to the start of the line, so `/skill:a /skill:b <task>` and `fix /skill:a this /skill:b` both read the two skills.

Typing a command name and a space lists the values its argument takes: models for `/model` and `/switch`, levels for `/effort`, languages for `/language`, timezones for `/timezone` (`/tz`), and the fixed words of commands such as `/plan`, `/memory`, `/fast`, `/autoreview`, `/loop`, `/subagents`, `/persona`, `/remote`, `/overnight`, `/mcp`, `/swarm` and `/irc`. The cursor starts on the value in force, and the chosen row is marked with the preset's rail (`▌` in Unicode/Nerd, `|` in ASCII), as in the pickers. Other spellings the server accepts (`enable`, `show`, `priority`, `rm`) appear once you type. A word followed by `<value>` leaves a space for that value; one followed by `[value]` can be sent as is. A list longer than eight rows ends with a count such as `↓ 16 more · 1/23`. `/goal` takes free text and opens no list.

Typing `@` or `~/` at the start of a word opens a list of files and folders: `@word` searches the workspace (skipping what `.gitignore` hides), `@dir/` and `~/dir/` list a folder. `@dir/name` also finds a folder called `dir` deeper in the workspace when the root has nothing for it. `tab` or `enter` takes a row; a folder stays open, a file closes the mention with a space.

## Interface and reply languages

Set English menus with `/language ui en` (also in **Settings → Appearance → TUI language**) and Korean replies with `/language reply ko`. The first saves `language` in local `tui.toml`; the second saves the daemon's separate `language` in `config.toml`. Use `/language ui auto` for local device locale, and `/language reply session ko` or `/language reply reset` to override only the current session or clear its override. Each side keeps its own environment override: `HORON_TUI_LANGUAGE` or `HORON_AGENT_LANGUAGE`. The existing one-code shortcut and TUI `--language` flag still request both languages for compatibility; prefer the scoped commands when they should differ.

## Transcript behavior

- A sent image reads as its `📷 #N` chip in your line, where you attached it, both live and after a resume; the model receives `[Image #N]` there.
- Your messages and tool calls are rail cards: a coloured rail on the left, and a faint tint behind running, failed and waiting calls where the terminal shows backgrounds. A tool call's header names its intent (or the tool) and says its state on the right: `preparing`, `running`, the elapsed time when finished, `failed`, `needs approval`, `allowed`, `allowed always`, `denied`, `not answered`, `cancelled` (you interrupted the turn) or `ended` (the turn ended another way); a finished call with no output says `(no output)`. A skill read shows as `✓ Read skill://<name>`. Blocks are separated by one blank row.
- Code blocks show a language row and colour keywords, strings, numbers and comments; `#` headings get a rule, task lists use checkboxes, and block quotes (including nested quotes, `[!NOTE]`..`[!CAUTION]` alerts, quoted code fences, and quoted tables) render behind thin quote bars (`▏` / `|`).
- The start screen shows `◆ horon`, `Send a message to start` and key hints. In a terminal at least 14 rows and 40 columns the input is a box with the status segments in its top border and key hints in its bottom border; a smaller terminal draws the status row above the draft and the hints below it.
- When a built-in file tool returns a verified diff, its collapsed card shows changed paths, added and removed counts, and numbered, highlighted change lines. Expand the card (default: `ctrl+o`) to inspect the original tool output, including context and messages. Outputs without a usable diff still use a plain preview.
- A line that arrives while an answer streams (a notice, a queued message, what a command answered) is drawn under the answer, which goes on growing above it.
- Tabs in tool output become spaces and other control characters are dropped, so card edges stay aligned.
- The wheel moves one row per event; events that arrive before the next frame are drawn together.
- A left-button drag selects conversation text. The selection follows the text when you scroll, dragging past the top or bottom edge scrolls that way, and `ctrl+c` (or `cmd+c` where the terminal passes it) copies it, including rows scrolled off screen, stripping card rails and repeated continuation quote bars without losing literal `| ` text. A line that was only wrapped on screen is copied as one line. Releasing the button copies nothing.
- The status line shows model, effort, context use (`8%|1M`), tokens and the session's average output speed (`tok/s`).
- The `Todos` panel disappears when every item is complete or cancelled. Use `/todo` to see the full list or reopen an item.
- The `Subagents` panel shows up to six queued or running `task` children as `name (role · model · effort)` with their latest tools. `/subagents` lists and changes the roles ([swarm.md](swarm.md#managing-subagents)); the TUI draws each role as a block with its source, model, effort and tools, each value followed by where it came from, plus a warning-colored `without` (`disallowedTools`) row and per-role `notes` warnings when present, in the interface language. A finished, failed or cancelled child stays as a row while a sibling still runs. The panel closes when the last child finishes or you switch sessions. Ask the agent to read `agent://<session_id>` for a saved answer or cancel an active job with `wait action="cancel" task_id="…"`.
- Multiple windows attached to one session stay in sync: peer user messages and injected steers appear in the transcript, `/clear-context` keeps other windows attached, model/effort/title/working-directory updates sync (including outside `horon session move` / `rename` edits), and `ask` prompts answered on another client auto-dismiss. Attaching to a local session whose folder is gone warns up front.
- Provider, stream, and disk-full turn failures show localized explanations and next-step hints across all five UI languages (`en`, `ko`, `jp`, `zh`, `es`); launch failures (including closed-home ownership/permission issues) surface immediate ANSI-stripped stderr diagnostics.
- When any other background job of this session ends (a `bash` job, for example), one line such as `background job · build · completed · 8.0s · exit 0` says so, also while the session is idle.
- Incoming IRC messages surface a system notice attributing the sender (`[IRC ← …]` for internal subagents/swarm peers, `[IRC external ← …]` for consented external sessions).
- While this session's tools run processes, the status line also shows each tool's share of the whole machine, CPU then memory (`bash 31%/4% · eval 2%/1%`); `/resources` lists every process. Shared MCP servers, language servers and the daemon itself are not counted.
- Each turn you start ends with one dim line, `TPS 145.8 tok/s. Cache hit 99.6%, 14.5s`: the turn's output speed from first to last streamed token, the share of its prompt tokens read from the provider's cache, and its whole duration, tools included. A figure that was not measured is left out (speed needs 500 ms of streaming). `transcript.turn_usage = false` hides the line.
- Completed GFM Markdown tables draw with aligned column widths. Text wider than its column wraps inside the cell, `<br>` starts a new line there, links keep their address, and a pane without 3 columns of room per table column shows the source. In addition, numeric comparison tables automatically add a chart underneath (`multiples` scaled per panel, `paired`, `grouped`, `bar`, `diverging`, `share`, `progress`, `line`, with a sweep headline, colour legend and `best` markers; incomplete streaming tables stay as source, and `transcript.charts = false` keeps the aligned table while hiding charts).
- Closed `chart` code fences (JSON spec or declarative `label: value` lines up to 16 KiB) draw through the same chart renderer (`transcript.charts` and `transcript.visual_blocks` apply; incomplete, malformed or oversized fences stay as source, and `symbols = "ascii"` uses `#` and `-`).
- `horon-tui --gallery[=<scene>]` previews the renderer offline without a daemon: 49 fixed scenes (`welcome`, `conversation`, `tools-states`, `approval`, `picker-failed`, `reconnecting`, `charts`, `narrow`, ...; an unknown name lists them all). Move with `n` and `p`, leave with `q`. `HORON_TUI_SYMBOLS`, `HORON_TUI_APPEARANCE_COLORS` and `NO_COLOR` apply to it.
- A list whose rows fail to load stays open and shows the failure in place of the rows. While the connection comes back after the server restarted, the banner says `reconnecting` (relaunching an observably dead local runtime on attempt 1 in under 1 s with a 10 s launch-failure cooldown, while keeping the 30 s dial-only window during an active reload or explicit/forwarded socket); a failed reconnect shows the ANSI-stripped reason. `esc` on the `no matching commands` row closes it without interrupting a running turn.

## Limits

Below 20×6 cells the client preserves the draft and ignores input. An approval can use the whole screen. If the action and choices still do not fit, enlarge the terminal before answering. It exits `1` on a pipe. Restored sessions (`horon --resume <id>`, `/resume <id>`) redraw their whole stored history; older compacted parts are read with `history://current`.
