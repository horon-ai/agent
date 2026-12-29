# Searching code, the web and past work

## Pick the tool

| You want | Tool |
| --- | --- |
| Lines containing text or a regex | `agentgrep` (default `mode: grep`; `regex: true` for a regex) |
| Files by name | `agentgrep` `mode: find` |
| A file's structure (symbols, headings) | `agentgrep` `mode: outline` with `file` |
| Where code for a plain-language description lives | `agentgrep` `mode: locate` with `query` |
| Relationships between symbols | `agentgrep` `mode: trace` |
| Code by syntax shape (`foo($A)`) | `ast_grep` |
| Definitions, references, hover, symbols, diagnostics, rename, code actions | `lsp` |
| A web search | `web_search` |
| One web page | `webfetch` |
| A page that needs a browser: your app on `localhost`, a form, a sign-in, a picture of it | `browser` |
| Something said in an earlier session | `session_search` |
| Something earlier in this conversation (after compaction) | `conversation_search` |
| Horon's own docs | `horon`, then `read horon://<page>` |

## `agentgrep`

- `before`/`after` (up to 20) show context lines; `paths_only: true` lists files only.
- Inside a git repository it honors `.gitignore`; outside one it walks everything, including `node_modules`. Pass `path` and `glob` to narrow it.
- `type` takes a type name of ripgrep (`python`, `yaml`, `make`), an extension (`tsx`), or several with commas.
- UTF-16 files with a byte order mark are searched too.
- `path` or `file` with one file searches that file alone, even an ignored one; a missing or unreadable `path` returns an explicit error. A `glob` follows ripgrep's `-g`, strips leading `./`, and splits comma-separated patterns (`*.log` also finds ignored logs, and `!dist/` leaves out the folder).
- Paths in the result are workspace-relative and use `/` on every system. `find` mode counts binary files accurately, zero-match searches append a `searched_note` explaining where they looked (`paths_only: true` keeps pure paths), and entries matching `[tools] restricted_paths` are omitted with `Files that match restricted_paths were left out; name one by its path to ask for it.`
- Each output line is capped at 240 bytes (`[line cut]` marks a cut line); the whole result is capped at 48 KiB, with the rest in an `artifact://` address.
- `locate` is local and deterministic; its result starts with `confidence: ok|low|none`.

## `ast_grep`

`pattern`, optional `lang`, and `path` (or `paths`; one string or an array; default the working directory). Results use workspace-relative paths, and entries matching `[tools] restricted_paths` are omitted with the withheld notice (`Files that match restricted_paths were left out; name one by its path to ask for it.`). Metavariables work in Python, Go, Rust, TypeScript and the other supported languages. A search that finds nothing says where it looked and how many files of a supported language it scanned, so a zero from the wrong folder is visible.

## `lsp`

The language server must be on `PATH` and the project's own toolchain must be installed.

| Error tail | Fix |
| --- | --- |
| `Could not find a valid TypeScript installation` | `npm i -D typescript` in the project |
| `Unknown binary 'rust-analyzer'` | `rustup component add rust-analyzer` (the `~/.cargo/bin` file is only a proxy) |
| `pyright-langserver` not found | `npm i -g pyright` |

When a server fails to start, stops responding or times out, the error quotes its last stderr lines (up to 8). `action: status` lists running servers. `horon diagnostics <files>` gives the same diagnostics from the shell.

Once a server runs, it also checks every file the model changes below its root. The change does not wait for the check. New errors reach the model with the results of a later tool call; a turn that is about to end waits up to 1.5 seconds for them and goes on when there are any. Warnings, and errors already told, are left out. `[tools] edit_diagnostics = "start"` also starts an installed server for a changed file, `"off"` checks nothing.

## `web_search`

- Engines: `duckduckgo`, `bing`, `searxng`, `custom` (`[websearch] custom`, an HTTP JSON endpoint). With no `engine` the configured order is tried. Each gets 30 seconds.
- `num_results` defaults to 8 and clamps to `1..=20`. `bing_market` (or `HORON_AGENT_BING_MARKET`) picks the Bing market. HTML entities in titles and snippets are decoded.
- An answer without results names the engines tried and what went wrong; try another engine before concluding nothing exists. Results that come from a fallback engine say so.
- Titles are cut at 200 characters and snippets at 600. Read the page itself with `webfetch`.

## `webfetch`

Downloads up to 5 MB and returns at most 40,000 bytes of text, with the full body in an `artifact://` address. Loopback and private addresses are refused. `timeout` clamps to `1..=120` seconds, an optional `prompt` field is accepted, and HTTP error responses include up to 500 characters of the response body.

- `format`: `markdown` (default) keeps headings, lists, tables, code blocks and links, `text` drops the marks, `html` is the page as sent. Menus, side notes and form controls are left out of the first two.
- JSON and other text comes back unchanged. Pages in other encodings, such as EUC-KR, are converted (scanning the first 8 KiB for `<meta charset>`).
- A picture, PDF or other binary file is refused: save it with `bash` and open it with `read`.
- Scripts don't run. A page that is drawn by one needs `browser`.

## `browser`

Opens pages in a real browser and shows them as text: Chrome, Chromium, Edge or Brave, whichever is installed. Horon installs none and starts it at the first `open`, with an empty profile that is deleted afterwards. Your own browser, its tabs and its logins are not touched.

| Action | Use |
| --- | --- |
| `open` (`url`, `size` such as `390x844`, `visible`) | A validated web address, `localhost:3000` or `file:///path` (`file://` enforces `[tools] restricted_paths`). The answer is the page's text, with a mark such as `[e12]` on everything that can be used |
| `click`, `type` (`text`, `submit`, `keep`), `press` (`key`), `select` (`text`), `scroll` (`to`) | Act on `target`, a mark or a CSS selector. The answer shows only the lines that changed |
| `look` (`target`) | The page again, or one part of it. A text over 600 characters is cut in the page and whole in its part |
| `wait` (`text` or `target`, `gone`) | Until something is there, or no longer is |
| `evaluate` (`script`) | JavaScript in the page; the last value is the answer |
| `screenshot` (`target`, `full_page`) | A picture, for layout and colours |
| `messages` | What the console and failed requests said since the last call |
| `back`, `close` | Go back; end the browser |

- Clicks and keys are real input events. A click on something that is covered, disabled or hidden says so instead of doing nothing.
- An action waits until the page has been still for a moment, at most `timeout_secs` (default 15, up to 120). Errors of the page are shown with the action that caused them.
- A file that an address or a click would download is named and not saved.
- A page whose scripts never end answers nothing; `open` puts a new page in its place.
- `visible: true` opens a window, so that you can sign in or take part; the session goes on in it.
- `confirm` and `prompt` dialogs are dismissed unless `accept_dialogs` is set.
- Everything except `look`, `wait`, `screenshot` and `messages` asks for approval like `bash`. With `[sandbox]` on the tool is refused, because a browser cannot be confined to the workspace.
- The browser ends with the session, and after the idle window of `[server] idle_hibernation_secs`.
- `[browser] path` or `HORON_AGENT_BROWSER` names another program of the Chromium family; `[browser] enabled = false` removes the tool.

## `conversation_search`

Finds the messages of this conversation that hold the `query` as it is written, in their order. When none does, it finds those that hold most of its words, best first, and says so. Compacted messages are included. `stats` reports the stored conversation: its turns, the messages still in context, whether a summary replaced earlier ones, and the tokens of the last request.

## `session_search`

Searches earlier sessions; the current session and tool noise are hidden by default. A Korean word also finds itself with another particle or none (`회의록이` finds `회의록을`). `role` filters `user`, `assistant`, `metadata`; `source` can include other agents' histories (`claude`, `codex`, `pi`, `opencode`, `cursor`). Hits are excerpts; `history://` reads only this session and the sessions it spawned ([read-addresses.md](read-addresses.md)).
