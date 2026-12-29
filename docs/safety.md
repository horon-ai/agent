# Safety and approvals

## Approval mode

`[tools] approval_mode` decides which calls wait for a person.

| Mode | Asks before |
| --- | --- |
| `yolo` (default), `off` | Nothing ordinary; the independent guards below still apply |
| `write` | Running a process (including `eval`, `debug`, `browser`, a `monitor` command, and `mcp` `connect` or `reload`), accessing the network, or writing or appending to a named file. A write effect alone with no path, such as `todo`, does not prompt. |
| `all`, or a name this version does not know | Every call that is not read-only |

In the terminal client a parked call shows a prompt: `y` once, `a` always (for calls like it), `n` deny. `[tools] bash_patterns` rules are checked before the mode; the first match wins. They judge the command of `bash`, of a `monitor` and of an ad hoc `mcp` `connect` alike. Scoped workspace-tool, file and folder approval grants persist for `[tools] approval_grant_ttl_days` (default `7`) and can be managed with `horon approvals grants list` and `horon approvals grants revoke`. `[tools] restricted_paths` and `[tools] dual_confirm_classes` add explicit protected paths (globs such as `"**/.env"`, `"~/.ssh/**"` or `"**/*.{pem,key}"`) and dual-confirmation classes. `restricted_paths` is enforced across `read` (including archives, SQLite databases, selectors, and `skill://`/`rule://` URIs), `write`, `edit`, `apply_patch`, `replace`, `ls`, `agentgrep`, `ast_grep`, `ast_edit`, `lsp`, `debug`, `monitor`, `generate_image`, and `browser` `file://` URLs; directory listings and search tools omit matching paths and append `Files that match restricted_paths were left out; name one by its path to ask for it.` An unattended session that stops for approval is answered with `horon approvals resolve` ([sessions.md](sessions.md)). The answer releases that one call, or keeps refusing it, the next time the session asks for it: nothing runs by itself, so continue the run with `horon --resume <id> run "<message>"`.

An administrator can fix the mode and the sandbox for a whole machine ([configuration.md](configuration.md#settings-an-administrator-fixes)).

## Plan mode

With `[tools] plan_mode = true` (off by default), `alt+m` or `/plan on` makes the session read-only while it drafts a plan. Only read-only calls run, web searches and fetches among them; writes and process launches are refused with `plan_mode`. Once the plan is approved, effects are allowed again. `/plan off` leaves plan mode. A session stays in plan mode, with its plan, when the server restarts or you open it another day, and `/fork`, `/side`, and handoffs inherit plan mode and its plan from the parent session; `horon run --plan` covers that run only.

## Guards that always apply

| Guard | What it refuses |
| --- | --- |
| Destructive-command gate (`bash`) | Commands with a broad blast radius ask for a reasoned confirmation that a blind retry cannot satisfy; `/`, `$HOME`, credential stores and device nodes are never deleted. Every command in a chain is checked, including one after `&` or behind `VAR=value`. A variable the command sets once, unconditionally, to a literal path (`D=$HORON_AGENT_SCRATCH_DIR/run; rm -rf "$D"`) is judged by that path, a `for` variable by each literal word of its list, and a path from a plain `mktemp` as a temporary file; any other variable target still asks |
| Protected delete paths | `apply_patch`, `edit` with `delete: true` and other deletes of protected paths |
| Workspace containment (hosted only) | In a hosted process, file writes outside the workspace and `--add-dir` roots, including through `..` or symlinks; a process serving its own operator writes outside the workspace |
| Missing working directory (`gone_dir`) | File writes targeting a deleted or renamed session working directory (checked on both raw and canonical realpaths) are refused so tools do not silently recreate the old folder; move the session with `horon session move <id> <new folder> --apply` or name an existing directory |
| Special files and FIFOs | Named pipes (FIFOs) and other non-regular files are refused without blocking across mutating tools, exports (`horon export`, `memory export`, `volume export`), config reads, and secret files (`0600`/`0400`, no symlinks) |
| Generated files | Writes to files marked generated (`[tools] block_auto_generated`) |
| Network targets | `webfetch` to loopback or private addresses |
| `git_guard` (opt-in) | `git stash`, `reset --hard` and branch moves in a shared main checkout |

When a guard refuses, change the plan (a narrower path, a different command), do not retry the same call: the loop guard ends the turn after repeated identical refusals ([turns.md](turns.md)).

## Sandbox

`[sandbox] enabled = true` (or `HORON_AGENT_SANDBOX=1`) lets the operating system keep the commands the model starts inside the workspace. Off by default.

| Case | What happens |
| --- | --- |
| `bash`, `monitor`, `eval` or `debug` writes in the working directory, an `--add-dir` folder, a temporary folder, the repository's `.git` or a `[sandbox] writable` folder | Works as usual |
| They write, delete or rename anywhere else | The system refuses it (`Operation not permitted`, `Permission denied`), also for programs the command starts; the result ends with a `[sandbox: …]` line |
| `[sandbox] network = false` | They cannot open network connections, localhost included on Linux and macOS; `webfetch` and `web_search` still work |
| `write`, `edit` and the other file tools name a path outside those folders | Refused (`workspace boundary`) |
| `mcp` `connect` with a `command`, or a child with a `working_dir` outside | Refused; a server in the MCP configuration still connects by name |
| `browser` | Refused while the sandbox is on: a browser needs system services outside the workspace |
| Windows, FreeBSD, Linux before 5.13 | Commands are refused while the sandbox is on, never run without it |

A build that writes caches in the home folder needs them listed: `writable = ["~/.cargo", "~/.npm"]`. When a call is refused, work inside the workspace or tell the user which folder is missing.

## Asking the user: `ask`

| Situation | Result |
| --- | --- |
| A client that can answer is attached | Waits up to `timeout_secs` (1–300, default 300) |
| No client attached | Answers at once by `[tools] ask_policy`: `recommended` (default) takes the recommended option; `error` refuses so the model decides alone |
| The wait runs out or the client leaves | Falls back to the policy and says why |

Use `ask` only when the choice cannot be made from the repository, the conversation or memory; set a short `timeout_secs` in unattended runs.

## Secrets

- A session is stored as it was said: a credential in a message, a tool call or a command's output stays readable in `<home>/sessions/<id>/events.jsonl` (file mode `0600`). `secrets_mode = "obfuscate"` or `"block"` masks tool results before they are stored; `horon session delete <id> --yes` removes the session.
- `horon export` (Markdown, `--html`, `--json`) strips 7-bit and 8-bit (C1) ANSI escape sequences before redacting recognizable credentials: keys of common services (including expanded cloud/provider token shapes), `password=…` and the like, private keys, and the password in an address such as `postgres://user:…@host`. A secret of another shape stays readable, so read an export before you share it. `horon session export` copies the original events unredacted, so treat its folder like the session itself.
- `[tools] secrets_mode`: `off` (default) sends text unchanged; `obfuscate` replaces detected credentials with stable placeholders `«SECRET:<label>:<base>»` in the in-memory `SessionSecrets` vault toward the provider and restores them for tools; `block`, or a name this version does not know, refuses calls that would send a credential outward. When a resumed or restarted session under `obfuscate` attempts a mutating, process, network, `yield`, or package-command call carrying a `«SECRET:...»` placeholder whose real value is no longer in the vault, the `lost_secret` gate fails closed (`Nothing was done: «SECRET:...» stands for a value that was hidden from you...`), skipping only the UI-only `intent` field.
- Never write keys into memory or skills.

## Workspace trust

Project-local MCP configuration does not run until its digest is trusted (`--trust-workspace`, or `HORON_AGENT_WORKSPACE_TRUST=trust|deny`). See [mcp.md](mcp.md).

## Crash bundles

`[features] crash_bundles = true` (default) saves a local bundle when the agent crashes, for a bug report; nothing is uploaded. On or off, a panic after startup also leaves a redacted `PANIC` line in the error log under `<home>/logs/errors/` ([troubleshooting.md](troubleshooting.md)).
