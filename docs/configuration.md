# Configuration

## Where things live

| Item | Location |
| --- | --- |
| Data home | `~/.horon`, or `HORON_HOME` |
| Main config | `<home>/config.toml` |
| MCP servers | `<home>/mcp.json`, plus project `.horon/mcp.json`, `.mcp.json`, `.claude/mcp.json` ([mcp.md](mcp.md)) |
| Sessions | `<home>/sessions/<id>/` |
| Memory | `<home>/memory/` ([memory.md](memory.md)) |
| Rules | `<home>/rules/`, `<home>/RULES.md`, `~/.agents/rules/`, `~/.agent/rules/`, project `.horon/rules/`, `.agents/rules/`, `.agent/rules/`, `.omp/rules/`, `.horon/RULES.md`, `.omp/RULES.md`, plus `~/.omp/agent/rules/` and `~/.omp/agent/RULES.md` when `[rules] omp_user = true` |
| Skills | `<home>/skills/`, project `.horon/skills/` ([skills.md](skills.md)) |
| Packages | `<home>/packages/` ([packages.md](packages.md)) |
| Terminal client files | see [tui.md](tui.md) |
| Daemon sockets | the runtime directory: `HORON_AGENT_RUNTIME_DIR`, else `XDG_RUNTIME_DIR`, else the per-user temp directory (`$TMPDIR` on macOS); named pipes on Windows. Whitespace-only values of `HORON_HOME`, `HORON_AGENT_RUNTIME_DIR`, `XDG_RUNTIME_DIR`, and `TMPDIR` count as unset. The first data home to start a daemon uses these sockets; a command of another `HORON_HOME` finds them taken and uses `horon-home-<digest>` below that directory. An explicit `HORON_AGENT_RUNTIME_DIR` or `--socket` is used as given, with a warning when its daemon belongs to another home |

`--isolated-profile <name>` keeps config, sessions, credentials and daemon sockets in a separate local profile.

## Validate before launch

`horon config check [--json]` exits `1` on malformed TOML, an unknown key, an invalid language or timezone, a mode this version does not know (`approval_mode`, a tool profile, `[storage] sync`, `[irc] external_policy` and the like), or a `[provider] default_provider` that names no profile. A setting this version accepts and does not use (such as `[ambient] allow_api_keys`) or a hook command that cannot start (missing binary, not executable, or unclosed quote) gets a `note` line and does not change the exit code. `horon config show [--json]` prints the effective configuration, `horon config get <key>` reads one allow-listed effective key (including `language` and `timezone`), and `horon config set <key> <value>` persists writable settings such as `language` (`auto`, `en`, `ko`, `jp`, `zh`, `es`), `timezone` (`auto` or an IANA zone), or `memory.backend`. Commands that save a setting change only that key and keep comments and the rest of the file.

Ambient mode (`[ambient]` defaults: `enabled = false`, `min_interval_minutes = 5`, `max_interval_minutes = 120`, `pause_on_active_session = true`, `proactive_work = true`, `work_branch_prefix = "ambient/"`, `approval_timeout_secs = 1800`, `approval_default_on_timeout = "deny"`, `approval_for_clientless_runs = false`) runs each cycle on `[ambient] model`, a name from `horon model list`, or on the model of a new session when it is not set. `[ambient] provider` names the profile that model belongs to (using its `default_model` when `model` is unset). A cycle that cannot use the chosen model does not run, and ambient cycles honor explicit tool restrictions (`[tools] disabled`, `managed.toml`, `[tools.load_mode] <tool> = "off"`, and `profile = "none"`). It uses the provider's credentials, API keys included. A task that is scheduled for the ambient agent starts a cycle when it is due, `min_interval_minutes` after the last one at the earliest, and leaves the queue only after a cycle completes successfully (failed cycles preserve due tasks for retry). Besides these tasks a cycle tends the memory graph, when `memory.backend` is `wiki`, and looks for useful work in your recent sessions and git history; `proactive_work = false` switches that off, and `work_branch_prefix` (default `ambient/`) starts the names of its branches. Before it changes code a cycle asks: `horon permissions` lists what waits for an answer, and `horon permissions approve <id>` or `horon permissions deny <id>` answers it, with `--note` for a message to the agent.

By default a cycle may spend as much as any other session. Two settings under `[ambient]` limit what the cycles and the agents they start use in 24 hours: `api_daily_budget` in tokens, cached ones included, and `daily_budget_usd` in USD at list price (a negative or non-finite value stops cycles immediately as an invalid daily budget). Once either is used up no model request is sent, a running cycle ends, and the next one waits until enough of the spending is a day old. The request that crosses the limit is still paid for. `daily_budget_usd` needs a model with a known price, so set `api_daily_budget` for a subscription or an unlisted model. Tasks you schedule in a conversation do not count. `horon ambient status` shows the spending under `last_24_hours`.

For invalid TOML in `config.toml`, `managed.toml` or a run overlay, the diagnostic names the file and the line and column when available. It omits the source line because it may contain credentials.

A `config.toml` that cannot be parsed stops every command that starts a session or a daemon, and names the error; `serve` itself starts on the defaults with a warning. A process that is already running keeps the settings from before the file broke. An access value nobody defined takes the restrictive choice: an unknown `approval_mode` asks like `all`, an unknown `secrets_mode` blocks, and an unknown tool profile becomes `core` (`acp` for `[acp] tool_profile`). `horon run --config <file>` refuses an unknown key or access value.

A configuration change is picked up by the next session; a running session keeps its tool tiers until it ends.

## Settings an administrator fixes

An administrator can fix settings for everyone on a machine in one file with the keys of `config.toml`:

| System | File |
| --- | --- |
| Linux, FreeBSD | `/etc/horon/managed.toml` |
| macOS | `/Library/Application Support/Horon/managed.toml` |
| Windows | `C:\Program Files\Horon\managed.toml` |

```toml
[tools]
approval_mode = "write"
disabled = ["browser"]

[sandbox]
enabled = true
```

- Its values win over `config.toml`, `--config` files, flags and environment variables. Tables merge key by key, so everything it does not name stays the user's; a list replaces the user's list.
- A launch flag (`--model`, `--provider-profile`, `--advisor`, `--thinking`, `--tool-profile`, `--tools`, `--disabled-tools`, `--disable-base-tools`, `--mcp-tools`, `--mcp-tools-token-threshold`, `--language`, `--timezone`, `--role`, `--prewalk`, `--no-prewalk`, `--service-tier`, `--persona`), slash command, or client request that asks for another value of a fixed setting is refused with the setting and the file. One that asks for the fixed value works. Managed locks also govern `[features] memory`, `[memory] backend` (blocking `/memory off`, `/memory backend`, and persisted per-session overrides), and live `/advisor` toggles.
- `horon config show` names the file beside each value it fixes, and `horon config set` refuses to change one. When a value does not change although `config.toml` says otherwise, look there first.
- An editor that switches a session's approval mode can ask more often than the file says, not less.
- A mistake does not lift a policy: with a file that cannot be read or parsed, has an unknown key, or a value this version does not know, Horon does not start and says what is wrong. A running daemon keeps the values it had. `horon update`, `horon version` and `horon config` still work.
- Write `language` and `timezone` under `[display]`.
- It fixes settings, not people: MCP servers come from `mcp.json`, and someone who may run other programs can run another agent.

## Edit memory settings

Use `/settings` → **Memory** or `horon config set mnemopi.recall_limit 12` to save a backend option. Inside a running session, `/memory config set mnemopi.recall_limit 12` uses the same validation. `horon config get mnemopi.recall_limit` reads the effective value rather than just the saved value: an environment override can still win. The memory editor writes the daemon’s `config.toml`, not the client’s `tui.toml`, and has no credential, endpoint, path, or project-bank controls. See [tui.md](tui.md) for details.

## Choosing a language and timezone

Use `horon --language ko --tz Asia/Seoul run "Summarize the changes"` for one launch. To save the defaults, run `horon config set language ko` and `horon config set timezone Asia/Seoul`. Check them with `horon config get language` and `horon config get timezone`.

For each setting, a launch flag overrides the environment. In the file, an explicit `[display]` value wins. If it is absent or `auto`, Horon checks the top-level key before detecting the host setting. Avoid defining the same key in both places. `config set` preserves comments on existing top-level keys. Resetting a setting to `auto` also resets its top-level fallback. Daemon slash commands (`/plan`, `/memory`, `/trim`, `/loop`, `/goal`, `/dirs`) reply in the session's active language. For a running terminal client, see [tui.md](tui.md). For session-only overrides, see [harness-api.md](harness-api.md).

## Defaults that matter

| Setting | Default | Other values |
| --- | --- | --- |
| Language (`--language`, `HORON_AGENT_LANGUAGE`, `[display] language` / top-level `language`) | `auto` (reads the host OS/device locale and falls back to `en` when unsupported) | `en`, `ko`, `jp`, `zh`, `es` (aliases `ja -> jp`, `cn -> zh` and regional tags normalize to canonical codes; an explicit setting always overrides OS detection) |
| Persona (`HORON_AGENT_PERSONA`, `[persona] active`) | `horon` (the built-in name and voice) | a global persona id from `~/.horon/personas/`; a `project:` persona is chosen per session or run only ([persona.md](persona.md)) |
| Tool profile (`--tool-profile`, `HORON_AGENT_TOOL_PROFILE`, `[tools] profile`) | `core` | `full`, `acp`, `minimal`/`lite`, `none` |
| Timezone (`--timezone` / `--tz`, `HORON_AGENT_TIMEZONE`, `[display] timezone` / top-level `timezone`) | `auto` (detects host OS timezone; falls back to `UTC`) | Any valid IANA timezone name (e.g. `Asia/Seoul`, `America/New_York`, `Europe/London`, `UTC`); stored/wire timestamps stay UTC while prompts, schedules, logs, and UI apply the active timezone |
| `[acp] profile` | `standard` | `extended`, `full` |
| `[tools] redo`, `codemode`, `lsp`, `debug`, `ast_tools`, `context_notes`, `managed_skills`, `checkpoint`, `generate_image` | `true` (`generate_image` registers only when the active profile defines `roles.image`) | `false` removes the tool |
| `[tools] edit_mode` | `hashline`: `edit` takes anchored `ops`, and `read` prints anchors unless a call passes `hashline: false` | `replace`: `edit` takes `old_string`/`new_string`. `HORON_AGENT_EDIT_MODE` overrides it for one process; `edit` accepts both forms either way |
| `[tools] irc` | `true` | `false`; `HORON_AGENT_IRC=0` removes it for one process |
| `[irc]` policy and limits | `external_policy = "ask"`, `consent_timeout_secs = 60`, `peer_rate_limit = 30`, `peer_rate_window_secs = 60`, `external_wake_budget = 20`, `external_wake_window_secs = 600`, `max_auto_turns = 8` | `external_policy`: `ask`, `allow`, `deny`, `confirm`; numeric caps clamp to ≥ 1 ([irc.md](irc.md)) |
| `[tools] eval` | `true` (needs Python 3.10+ on `PATH`; each cell is approved like `bash`) | `[tools] eval = false` or `[tools] disabled = ["eval"]` |
| `[tools] ask_policy` | `recommended` (an unanswered question takes the recommended option) | `error` (refuse; the model decides alone) |
| `[tools] bash_pty` | `auto` | `off`, `always` |
| `[tools] edit_diagnostics` | `running` (a language server that runs checks files the model changed; see [search-and-web.md](search-and-web.md)) | `start` (start an installed one for it), `off` |
| `[browser] enabled`, `path` | `true`, empty | `false` removes the `browser` tool; `path` names the program instead of the one it finds; `HORON_AGENT_BROWSER` per process |
| `[sandbox] enabled` | `false` | `true` confines `bash`, `monitor`, `eval`, `debug` and the file tools to the workspace; `network = false` and `writable = [...]` adjust it; `HORON_AGENT_SANDBOX` per process ([safety.md](safety.md#sandbox)) |
| `[memory] backend` | `off` in a fresh home (`wiki` when an existing wiki home is detected) | `wiki`, `sharpshooter`, `mnemopi`, `local`, `hindsight`; `HORON_AGENT_MEMORY_BACKEND` / `OMP_MEMORY_BACKEND` overrides per process; `[memory] protocol_enabled = false` keeps ACP/RPC sessions off unless opted in |
| `[provider] stream_idle_timeout_secs` | `180` (scaled `2x` on `high`, `3x` on `xhigh`, `4x` on `max`/`swarm`) | `HORON_AGENT_STREAM_IDLE_TIMEOUT_SECS` overrides the base; a profile's `stream_idle_timeout_secs` overrides without scaling |
| `[provider] max_retries` | `8` total attempts (including the initial request) on 429 with retry hint | `0` or `1` disables retries; `HORON_AGENT_MAX_RETRIES` overrides per process |
| `[features] crash_bundles` | `true` | `false` |
| `[features] turn_recovery` | `conservative` | `aggressive`, `off` |
| `[features] effort_keywords` | `true` | `false` |
| `[agents] swarm_delegation` | `auto` (automatic `task` delegation outside explicit swarm mode) | `eager`, `off`; `HORON_AGENT_SWARM_DELEGATION` per process |
| `[agents] task_max_concurrency` | 32 independent child tasks | 0 removes the concurrency limit |
| `[agents] task_max_runtime_secs` | 0 (no deadline) | Positive seconds per running child, excluding queue time |
| `[agents] task_model`, `task_effort` | unset (children keep the parent's model and effort) | A model id, `role:<name>` or `inherit`; an effort level or `inherit` ([swarm.md](swarm.md#subagent-model-and-effort)) |
| `[subagents.<name>] model`, `effort` | unset (the role's definition decides) | Same values; written by `horon agents set` and `/subagents set`, which keep the rest of `config.toml` as it is |
| `[agents] model_preset` | unset | A `[model_presets.<name>]` new top-level sessions start with ([providers.md](providers.md#model-presets)); `HORON_AGENT_MODEL_PRESET` per process |
| `[rules] omp_user` | `false` | `true` reads `~/.omp/agent/rules/` and `~/.omp/agent/RULES.md` |
| `[features] foreign_rules`, `stream_rules`, `repeat_guard` | `false` | `true` |
| `[features] foreign_rules_mode` | `"inline"` | `"rulebook"` (lists imported foreign rules as an index instead of inlining their full text) |
| `[autoreview] enabled`, `model` | `false`, unset (uses session model) | `enabled = true` runs an async read-only post-turn review on changed files; `model` overrides the reviewer model |
| `[autojudge] enabled`, `model`, `attempt_timeout_ms` | `false`, unset (`judge` role), `3000` | `enabled = true` asks the `judge` role on semantic premature stops; `0` uses the default `3000` ms, values above `30000` ms clamp |
| `[ambient]` | `enabled = false`, `min_interval_minutes = 5`, `max_interval_minutes = 120`, `pause_on_active_session = true`, `proactive_work = true`, `work_branch_prefix = "ambient/"`, `approval_timeout_secs = 1800`, `approval_default_on_timeout = "deny"`, `approval_for_clientless_runs = false` | Optional `provider`, `model`, `api_daily_budget`, `daily_budget_usd` |
| `[features] pricing_refresh` | `false` | `true`; `HORON_AGENT_PRICING_REFRESH=1\|0` per process |
| `[features] otel` | `false` | `true` sends OpenTelemetry traces, metrics and events; `HORON_AGENT_OTEL` per process ([telemetry](#opentelemetry)) |
| `[prewalk] enabled` | `false` | `true`, which needs `into` (a model id or `role:<name>`) |
| `[storage] sync` | `full` (power-loss durable) | `fast` (crash durable); `HORON_AGENT_STORAGE_SYNC` per process |
| `[server] idle_hibernation_secs` | `1800` (releases derived caches, a Python `eval` kernel, a program under `debug` and the `browser`) | `0` disables; `HORON_AGENT_IDLE_HIBERNATION_SECS` per process |

## Turning one tool off or forcing it eager

```toml
[tools]
disabled = ["generate_image"]

[tools.load_mode]
memory = "essential"   # send its schema in every request
batch = "off"          # never send it
```

See [tools.md](tools.md) for tiers.

## Environment-only settings

| Variable | Effect |
| --- | --- |
| `HORON_HOME` | Data home |
| `HORON_NO_TUI` | Bare `horon` stays headless |
| `HORON_AGENT_WORKSPACE_TRUST=trust\|deny` | Trust decision for project-local MCP config for one process |
| `HORON_AGENT_JOBS_ARTIFACT_RETENTION=rotate\|preserve` | `rotate` (default) reclaims the oldest background-task artifacts when full; `preserve` refuses new tasks instead |
| `HORON_AGENT_HOSTING_MODE`, `HORON_AGENT_TENANT_ID` | Hosted modes ([hosting.md](hosting.md)) |
| `HORON_AGENT_NO_AUTO_UPDATE` | Keeps the agent's own updater off (set by the npm launcher) |
| `HORON_AGENT_RUN_AUTO_POKE=0` | `horon run` does not continue unfinished todos |
| `HORON_AGENT_API_BIND`, `HORON_AGENT_API_INSECURE_BEHIND_PROXY` | TCP listener of `api-bridge` ([harness-api.md](harness-api.md)) |

## OpenTelemetry

`[features] otel = true` (or `HORON_AGENT_OTEL=1`) sends traces, metrics and events to an OpenTelemetry collector.

- **Traces**: one per turn, with a span for each model call and each tool call; a subagent's turn sits under the turn that started it.
- **Metrics**: how long turns, model calls and tool calls take (`gen_ai.invoke_agent.duration`, `gen_ai.client.inference.duration`, `gen_ai.execute_tool.duration`), tokens (`gen_ai.client.inference.usage.*`), cost at list price (`horon.cost.usage`, only for routes billed by the token), sessions started (`horon.session.count`) and changed lines (`horon.lines_of_code.count`, `type` is `added` or `removed`).
- **Events**: `horon.session.start` and `.end`, `horon.tool.blocked` (a refused call and what refused it), `horon.approval.resolved`, `horon.compaction`.

They carry names, durations, counts, the session and tool call ids, and the kind of a failure. They never carry prompts, answers, tool inputs or results, or error texts.

The standard variables choose what is sent and where. The server reads them when it starts.

| Variable | Effect |
| --- | --- |
| `OTEL_TRACES_EXPORTER`, `OTEL_METRICS_EXPORTER`, `OTEL_LOGS_EXPORTER` | `none` turns that signal off; default `otlp` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Collector address, default `http://localhost:4318`; `/v1/traces`, `/v1/metrics` or `/v1/logs` is added |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `..._METRICS_ENDPOINT`, `..._LOGS_ENDPOINT` | The full address of one signal instead |
| `OTEL_EXPORTER_OTLP_HEADERS` | `name=value,name=value`, URL-encoded, for keys |
| `OTEL_SERVICE_NAME`, `OTEL_RESOURCE_ATTRIBUTES` | Name (default `horon-agent`) and labels of this process |
| `OTEL_EXPORTER_OTLP_TIMEOUT` | Milliseconds per request, default `10000` |
| `OTEL_METRIC_EXPORT_INTERVAL` | Milliseconds between metric requests, default `60000` |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `cumulative` (default) or `delta`, for a backend that adds up itself |

Everything is sent over HTTP as JSON; gRPC is not supported, so name the collector's HTTP port. Nothing arriving? The server log has an `OpenTelemetry:` line that says why a request was refused. A collector without a metrics or logs pipeline answers `404`; set that signal's exporter to `none`.

Provider keys and profiles are covered in [providers.md](providers.md).
