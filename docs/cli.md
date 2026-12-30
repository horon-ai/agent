# Command line

`horon`, `hrn` and `horon-agent` are the same program. `horon --help` and `horon <command> --help` list every flag; this page says which command answers which need.

## Run the agent

| Need | Command | Notes |
| --- | --- | --- |
| Check and install what Horon needs | `horon setup` | Reports the interactive client, a model provider, git, Python 3.10+ and the Linux clipboard reader, then installs missing packages after one confirmation. `--check` (exit `1` when a required item is missing), `--json`, `--yes`, `--lsp` (language servers). See [install.md](install.md#after-installing-horon-setup) |
| Terminal client | `horon` | Inside a Tern terminal pane, registers Horon in Tern's `settings.json` and hands off directly to native Tern GUI chat (`tern acp horon`, no plugin required; set `HORON_NO_TERN=1` to disable); otherwise hands off to `horon-tui` ([overview.md](overview.md)) |
| One task, then exit | `horon run "<message>"` | Exits `1` on a guardrail stop, `length`, or an empty turn. Up to 6 follow-up turns continue unfinished todos (`HORON_AGENT_RUN_AUTO_POKE=0` disables). Stays open for background work that has to wake the agent, up to 30 minutes or `--max-time` ([shell.md](shell.md#background-tasks-wait)). With `--json` or `--ndjson`, `usage` in the closing record is the last request and `total_usage` the whole run. Supports `--thinking`, `--service-tier`, `--json`, `--ndjson`, `--no-session`, `--max-time <SECONDS>`, `--wait-async`, `--a2ui` / `--a2ui-catalog <URI>`, `--approval <write\|all>`, `--advisor <on\|off>`, `--config <FILE>`, `--persona <selector>`, `--system-prompt` / `--append-system-prompt` / `--system-template`, `--approve-plan`, `--print-thoughts`, `--no-pty`, `--max-cost <USD>`, `--warn-cost <USD>`, `--output-schema <SCHEMA\|@FILE>` |
| Line prompt | `horon repl` | No full-screen client |
| Daemon | `horon serve` | `--server-name <name>` gives it a stable identity |
| Daemon control | `horon server start\|reload\|stop\|promote` | `reload` keeps live sessions; `stop` needs `--force` and exits `1` without it or when the daemon keeps running |
| Editor | `horon acp` | [editors.md](editors.md) |
| Host program | `horon rpc` (or `--mode rpc`) | [rpc.md](rpc.md) |
| SDK socket | `horon api-bridge` (alias `api`) | [harness-api.md](harness-api.md) |
| Resume a session | `horon --resume <id>`, or bare `horon --resume` to pick one (a list when piped) | [sessions.md](sessions.md) |

### Global flags by task

| Task | Flags |
| --- | --- |
| Select a model | `-m/--model <id>`, `--provider-profile <name>`, `-p/--provider <id>` (built-in provider or configured `[providers.<name>]` profile, default `auto`), `--role <role>=<model>` |
| Set language and local time | `--language <code>`, `--timezone <IANA>` (alias `--tz`). Both default to `auto`. See [configuration.md](configuration.md) |
| Choose tools | `--tool-profile <profile>`, `--tools <names>`, `--disabled-tools <names>`, `--disable-base-tools`, `--mcp-tools <auto\|eager\|deferred>` ([tools.md](tools.md)) |
| Plan and track work | `--plan` (persists in interactive sessions; run-scoped in `horon run --plan`), `--goal <text>` with `--goal-budget <tokens>`, `--prewalk <model\|role:name>`, `--no-prewalk` |
| Switch main and subagent models together | `--model-preset <name>` (`run`, `repl`, interactive client; [providers.md](providers.md#model-presets)) |
| Control context | `--no-context-files`, `--no-rules`, `--rules <patterns>`, `--no-skills`, `--skills <patterns>` |
| Choose a workspace | `-C/--cwd <dir>`, `--remote-working-dir <dir>`, `--add-dir <path>`, `--trust-workspace` |
| Separate or resume sessions | `--isolated-profile <name>` (separate config, sessions, credentials and sockets), `--show-profile`, `--resume [<id>]`, `--continue` (latest session) |
| Control startup and output | `--quiet`, `--trace`, `--no-update` |

After argument parsing, `run --json` and `run --ndjson` report startup failures on stdout with `type` set to `error` and a `message`. Check the exit status too. Invalid command syntax exits `2` and prints usage on stderr. `-C <dir>` also sets the base directory for `agents create|edit --prompt-file`, `images --copy` and `tokens --file`.

For tab completion, run `source <(horon completions bash)` in Bash, `source <(horon completions zsh)` after `compinit` in Zsh, or `horon completions fish | source` in Fish. The scripts also recognize `horon-agent`, `hrn` and command aliases such as `sessions`.

On a terminal, `horon run`, `horon repl` and the session commands leave control sequences out of answers, tool output, titles and paths, so a file or a web page cannot change the window title, the clipboard or lines already printed. A pipe or a file gets every byte. When a command uses an unfamiliar flag or subcommand from another agent's CLI habits, Horon appends an `In horon this is: ...` hint to stderr (`src/cli/habits.rs`).

## Providers and models

| Command | Purpose |
| --- | --- |
| `horon provider add <name> --type <type> --base-url <url> --model <id>` | Add a profile; the first one becomes the default, a later one with `--set-default` ([providers.md](providers.md)) |
| `horon provider current [--json]` | Requested and resolved selection; `"ready": true` when usable |
| `horon provider status [--json]` | Credential source per profile, without calling providers |
| `horon provider diagnose [--check]` | Check profiles; `--check` queries model lists |
| `horon provider failover` | Which profiles take a prompt the default one cannot serve, in order, and what excludes the others ([providers.md](providers.md#when-a-provider-fails)) |
| `horon provider list` | Ids accepted by `-p` |
| `horon model list [--refresh] [--profile <name>]` | Model ids accepted by `-m`; `--search` exits `1` when nothing matches |
| `horon usage` / `horon stats [--from] [--through]` | Provider limits / stored local token usage |
| `horon tokens [TEXT\|--file PATH]` (alias `toks`) | Local token estimate |

## Sessions and unattended runs

| Command | Purpose |
| --- | --- |
| `horon session inspect\|select\|recovery\|doctor\|migrate\|cache\|move\|worktrees\|move-to-worktree\|remove-worktree\|anonymize\|import-transcript\|rename\|archive\|restore\|delete\|export\|import\|export-legacy\|recover-to` | Work on the event store, session caches and worktrees (alias `horon sessions`; mutating commands refuse a session open elsewhere with `the session is open in horon-tui or another Horon process; leave it there and try again`; [sessions.md](sessions.md)) |
| `horon export <session> [--html] [--out FILE]` | Redacted Markdown or offline HTML transcript |
| `horon runtime-state show --session <id>` | Live inputs and which are undetermined |
| `horon runtime-state resolve-input --session <id> --input <id> --action retry\|cancel` | Settle an undetermined input |
| `horon runtime-state export-legacy --session <id> [--json]` | Export a session's durable runtime state in legacy JSON format |
| `horon approvals resolve --request-id <id> [--tool-call-id <id>] --verdict retry\|skip` | Answer a run that stopped for a person ([sessions.md](sessions.md)) |
| `horon approvals grants list [--json] \| revoke (<id>... \| --all --yes)` | List or revoke persisted path and folder approval grants |

## Configuration, tools and extensions

| Command | Purpose |
| --- | --- |
| `horon persona list\|show [<selector>]\|use <id>\|new <selector>\|set <selector> <key> <value>\|delete <selector>\|reset\|validate <selector>` | Manage personas, the agent's name and voice ([persona.md](persona.md)); `--json` on `list` and `show` |
| `horon config show\|check [--json] \| get <key> \| set <key> <value>` | Effective configuration / validate `config.toml` (exit `1` on bad TOML, unknown keys or mode/access values, unknown default provider; emits `note` lines for no-effect settings and unstartable hook commands) / read one effective key or persist a writable key such as `language` or `memory.backend` |
| `horon mcp list\|test\|login\|logout <server>` | MCP servers and remote OAuth (warns on unreadable or malformed `mcp.json`; [mcp.md](mcp.md)) |
| `horon skills ...` | List skills with provenance, install from an approved source ([skills.md](skills.md)) |
| `horon package install\|list\|verify\|invoke\|disable\|enable\|remove` | Extension and plugin packages ([packages.md](packages.md)) |
| `horon memory list\|search\|export\|import\|stats` / `horon memory migrate` | Stored memories in the wiki store ([memory.md](memory.md)); inspect other backends with `/memory` inside a session |
| `horon preview <read\|agentgrep\|web_search> <json>` | Run one read-only tool without a model |
| `horon diagnostics <files...>` | Language-server diagnostics |
| `horon agents [list\|show\|create\|edit\|rename\|delete\|reset\|set]` | List and manage subagent roles, their model and effort ([swarm.md](swarm.md#managing-subagents)) |
| `horon api-credentials issue\|rotate\|revoke\|list` | Tokens for `api-bridge --api-bind` |
| `horon volume ...` | Back up or restore the memory wiki, delete this user's data ([hosting.md](hosting.md)) |

## Maintenance

`horon install-release` and `horon update` (both also register Horon in Tern's `settings.json` when Tern is present unless `HORON_NO_TERN=1`, `HORON_NO_SETUP=1`, or `CI` is set), `horon version [--json]`, `horon changelog [VERSION]`, `horon completions bash|zsh|fish`, `horon images ...` (generated images), `horon stream-rules [TEXT]`, `horon compact-text <FILE>`, `horon debug <command>`, `horon cloud move|return|where|attach|doctor`, `horon pair`, `horon permissions [approve|deny <id> [--note <text>]]` (what ambient mode asks to do), `horon ambient status|log|trigger|stop`.
