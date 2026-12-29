# Troubleshooting

Find the message or symptom, then follow the fix. Each row links to the page with the full rules.

## Starting and connecting

| Symptom | Cause | Fix |
| --- | --- | --- |
| `horon` prints a reason and exits `1` | Not a terminal, `HORON_NO_TUI` set, or no `horon-tui` beside the binary | Run in a terminal, unset the variable, or install the client ([install.md](install.md)) |
| `terminal too small` | Less than 20×6 cells | Enlarge the window |
| The server still reports the previous version after `horon update` | Open clients, reconnecting sessions or unfinished work keep the current server running | Keep working. The server switches automatically once idle. Older servers use the new version on their next start. |
| `LaunchFailed`: server or API bridge exited at once | Malformed `config.toml`, failed `managed.toml`, or refused hosting boundary | Read the captured stderr reason printed with the error (reconnect loops wait a 10 s cooldown before retrying) and run `horon config check` |
| `Horon cannot open <folder>: it belongs to another user` or closed home/ACL refusal | A run with `sudo` wrote into your home, or home/session folder permissions or Windows owner ACL are too permissive | Run the `chown` or `chmod 700` command the message names (on Windows, fix folder ownership/ACL to your user only). Run `horon` without `sudo` |
| `unsafe or non-private path` | A copied or restored `sessions` folder that others can read, or that you cannot write | `chmod 700` the folder the message names |
| `managed.toml` refusal (startup or flag/command rejected) | An administrator locked that setting in `managed.toml` or the file has an error | Run `horon config show` to see which key `managed.toml` fixes; ask the administrator if the lock must change ([configuration.md](configuration.md#settings-an-administrator-fixes)) |
| A warning that the daemon belongs to another data home | Two homes share one explicit `HORON_AGENT_RUNTIME_DIR` or socket, or the daemon is from an older version | Give each home its own, or restart the older daemon ([configuration.md](configuration.md)) |
| The status line says `disconnected` after a manual reload | The server restarted | The client retries for up to 90 seconds. If it stays disconnected, run `horon` again. To keep sessions connected during an upgrade, use `horon update` or `horon server reload --when-idle`. |
| `the work in progress stopped with the server` | The server crashed or was stopped during a turn. A reload continues the turn by itself | Send a message such as `continue`. The conversation up to the last finished step is kept |
| `No space left on device` (or Windows `os error 112` / `os error 39` / localized disk-full error) | The disk with `<home>` is full, so the turn could not be stored | Free some space and send the message again. What was stored before stays as it was |
| `The session's working directory does not exist` (`gone_dir`, or TUI missing-folder dialog) | The project folder was renamed or moved | Pick the new folder in the TUI dialog or run `horon session move <id> <new folder> --apply` |
| Secret file or export refused (`not a regular file`, symlink, or permissive permissions) | `env_file`, `--key-file`, or an export `--out` points to a FIFO, symlink, or group/world-readable file | Use a regular file and run `chmod 600` on secret files ([safety.md](safety.md)) |
| `horon --version` shows an unexpected number | Development builds number from git history | Compare `readlink <home>/builds/current/horon-agent` with the installed version folder |

## Model calls

| Message | Fix |
| --- | --- |
| The call names a missing `[providers.<name>]` table | Add a profile ([providers.md](providers.md)) |
| `No model provider is configured` though a profile exists | No default is set: `horon provider add` sets it for the first profile only; write `[provider] default_provider`, or pass `--provider-profile` |
| `Unknown provider profile` | Match `default_provider` / `--provider-profile` to a table name |
| `the request goes through the proxy in HTTPS_PROXY` | That proxy cannot be reached or refuses the host; correct the variable or list the host in `NO_PROXY` ([providers.md](providers.md#behind-a-company-network)) |
| `invalid peer certificate: UnknownIssuer` | Trust the company certificate ([providers.md](providers.md#behind-a-company-network)) |
| A turn that failed on a server error or a dropped answer | `/retry` in horon-tui runs the turn on from where it stopped |
| 401 / 403 / 404 / model not found | See the table in [providers.md](providers.md) |
| `an image in the conversation could not be processed` | A genuinely corrupt image is stored in the session; start a new session. Text-only model refusals and unsupported Gemini image types automatically substitute a text note so the session stays usable, and new reads refuse corrupt PNG/JPEG before sending ([read-addresses.md](read-addresses.md)) |
| Ambient cycle paused/stopped on daily budget | `[ambient]` `api_daily_budget` or `daily_budget_usd` was reached, or `daily_budget_usd` is negative/non-finite | Inspect `horon ambient status` (`last_24_hours`), wait for the 24-hour window to roll over, or fix `[ambient]` in `config.toml` ([configuration.md](configuration.md)) |
| `Unsupported ... model` when spawning a child | Pass `model` as `<profile>:<id>` ([swarm.md](swarm.md)) |

## Tools

| Message or symptom | Fix |
| --- | --- |
| `Loop guard refused "<tool>": this exact input has been sent 4 times` | Change the arguments or the approach; the turn ends after two refusals ([turns.md](turns.md)) |
| `toolbox run needs args` | Put the tool's arguments inside `args`; from the next request that tool is also callable directly ([tools.md](tools.md)) |
| `old_string not found` / found several times | Re-read the file; give more context or `replace_all: true` ([editing.md](editing.md)) |
| `No files changed: the patch failed preflight.` | A hunk did not match; re-read and regenerate that hunk; nothing was written |
| A stale hashline anchor | `read` again (with `hashline: true` under `edit_mode = "replace"`) and use the new anchors |
| `lsp` fails with a stderr tail | Install the language server and the project's toolchain ([search-and-web.md](search-and-web.md)) |
| A web search returns nothing | Try another `engine` before concluding |
| Output ends with an `artifact://` address | `read` that address with a line range |
| `ast_grep` finds nothing | Check the folder and file count the result names; pass `path` |
| A destructive command is refused | Narrow the target; protected paths are never deleted ([safety.md](safety.md)) |
| `Nothing was done: «SECRET:...» stands for a value that was hidden from you` (`lost_secret`) | Under `secrets_mode = "obfuscate"`, a resumed session no longer holds that placeholder's real value in its in-memory vault | Re-read the source or supply the real credential again so the session vault captures it ([safety.md](safety.md#secrets)) |
| `Files that match restricted_paths were left out; name one by its path to ask for it.` | Listing or search skipped entries matching `[tools] restricted_paths` | Name the exact path in a direct `read` or tool call if you want to ask for approval ([safety.md](safety.md)) |
| Unreadable `mcp.json`, unstartable `pre_tool` hook, or MCP server crash (`LastWords`) | Invalid JSON/permissions in `mcp.json`, missing/non-executable hook binary, or an MCP child exited with stderr | Run `horon config check` and `horon mcp list`, inspect the server's `LastWords` stderr excerpt, and fix the command or JSON ([mcp.md](mcp.md), [hooks.md](hooks.md)) |
| `plan_mode` refusal | Leave plan mode or get the plan approved |
| `IRC is unavailable` | The session is not hosted by a daemon ([irc.md](irc.md)) |
| `HOSTED_POLICY` | The hosting mode forbids it ([hosting.md](hosting.md)) |

## Sessions

| Symptom | Fix |
| --- | --- |
| `session is open` or `the session is open in horon-tui or another Horon process; leave it there and try again` (`OPEN_ELSEWHERE`) | Detach or close the session in the other Horon process first; after disconnect the daemon releases it in about 30 s ([sessions.md](sessions.md)) |
| Divergent `conflict_heads` after import | Run `horon session inspect <id>` to see each branch tip, then `horon session select <id> <head>` to choose which branch continues ([sessions.md](sessions.md)) |
| Damaged session or non-zero `torn_tail_bytes` on resume / `session doctor` | Run `horon session recover-to <id> --output <new folder>` to salvage the verified prefix without overwriting the original ([sessions.md](sessions.md)) |
| Older messages are missing after resume | They were compacted; `read history://current` |
| `undo` has nothing to revert | Undo history does not survive a restart |
| A project MCP server is missing | Trust the workspace ([mcp.md](mcp.md)) |
| The agent says your `AGENTS.md` or a rule could not be read | Save the file it names as UTF-8 |
| A run stopped waiting for a decision | `horon runtime-state show` / `horon approvals resolve` ([sessions.md](sessions.md)) |

## Gathering evidence

`horon provider diagnose --check`, `horon config check`, `horon session inspect <id>`, `horon mcp list`, and the daemon log under `<home>/logs/`. A warning or an error is in that file at once; other lines follow within a few milliseconds.

To fix a failure, start with the error log, `<home>/logs/errors/horon-agent-errors-<date>.log`. It holds only that day's `ERROR`, `CRASH` and `PANIC` lines:

- An `ERROR` or `CRASH` line carries `[at <file>:<line>]`, the code that logged it. An error reported by a platform adapter has none.
- A `PANIC` line gives the thread, the panic location and the redacted message. It is written even with `[features] crash_bundles = false`.
- The file appears at the first error of a day. Files older than 7 days are removed when the agent next starts.

A crash also leaves a local bundle under `<home>/crashes/`; its directory is named at the end of the `PANIC` line.
