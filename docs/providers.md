# Providers and models

Every model request goes straight to the endpoint of one provider profile. The profile's `type` picks the wire; nothing relays in between.

## Add a profile

```sh
horon provider add my-gw --type openai-compatible --base-url https://llm.example.com/v1 --model my-model
horon provider current --json     # "ready": true when local setup resolves
```

The first profile also becomes `[provider] default_provider`; pass `--set-default` to make a later one the default. Choose a profile name that is not a built-in provider ID or alias; the profile name and the `--type` value are separate. A `[providers.<name>]` written by hand under a built-in ID replaces that built-in for launches, resumes and `/model`. A model id may contain a colon or an `@`, as in `mistral:7b`; with `--provider-profile`, or when the profile lists it, it is that profile's own model. `provider current` checks whether the local configuration can initialize a provider. A successful report is not a connectivity, credential, or model-access test.

Or write it in `<home>/config.toml`:

```toml
[provider]
default_provider = "my-gw"

[providers.my-gw]
type = "openai-compatible"
base_url = "https://llm.example.com/v1"
api_key_env = "MY_GW_API_KEY"
default_model = "my-model"

[[providers.my-gw.models]]
id = "my-model"
context_window = 128000
```

| `type` | Request | Default auth header |
| --- | --- | --- |
| `openai-compatible` (default) | `POST {base_url}/chat/completions` | `Authorization: Bearer` |
| `openai-responses` | `POST {base_url}/responses` | `Authorization: Bearer` |
| `anthropic-compatible` | `POST {base_url}/messages` | `x-api-key` |
| `gemini-compatible` | `POST {base_url}/models/{model}:streamGenerateContent?alt=sse` | `x-goog-api-key` |

A `base_url` that already ends with the wire path is used as is. `open-router` is not a type; use `openai-compatible` with that host.

## Profile keys

| Key | Meaning |
| --- | --- |
| `base_url` | Required; include the API prefix such as `/v1` |
| `api_key_env` | Variable holding the key, checked first |
| `env_file` | Key file in the config directory, `NAME=value` lines (narrowed to `0600` on Unix; symlinks, FIFOs, and non-regular files are refused) |
| `auth` | `bearer`, `header` (with `auth_header`), or `none`; omitted means the type default |
| `requires_api_key` | `false` for a keyless local endpoint |
| `default_model` | Model used when none is chosen |
| `[[providers.<name>.models]]` | `id` plus optional `context_window` (a positive profile-specific limit that takes precedence over model defaults), `input` (`["text","image"]`), `reasoning`, `reasoning_effort` |
| `headers`, `extra_body` | Extra HTTP headers / JSON merged into every request body |
| `session_header` | Header that carries the session id, for gateways that keep one upstream conversation per session |
| `stream_first_event_timeout_secs` | Seconds to the first meaningful event, independent of the idle limit |
| `stream_idle_timeout_secs` | Seconds between meaningful events. A profile value overrides the global limit without effort scaling. |
| `prompt_cache_key` | `true` always, `false` never, empty only for api.openai.com and openrouter.ai |

The Chat and Responses cache key follows the session lineage, not a copy of the changing prompt. Anthropic Messages uses up to four breakpoints. `HORON_AGENT_ANTHROPIC_PROMPT_CACHE_RETENTION` accepts `long` for one hour on supported models or `off` to send none. A cache key or breakpoint does not confirm a cache hit.

A gateway that lists its own models (`/models`) needs no `models` entries: `horon model list --refresh --profile <name>` shows what it serves, including route ids such as `group/<name>`.

## Choosing a model

| Need | How |
| --- | --- |
| One run | `horon run -m <id> ...` or `--provider-profile <name>` |
| The current session (TUI) | `/model` (also `/switch`) |
| A named bundle of main and subagent models and efforts | `/modelpreset apply <name>` (`[model_presets.<name>]`; see below) |
| A different model for a workload | Model roles (below) |

A model switch keeps the session on the profile that serves the new model, so a spawned swarm worker inherits the same profile and model.

## Model presets

```toml
[model_presets.focus]
model = "daily-model"
effort = "high"
[model_presets.focus.subagents.all]     # every subagent without its own entry
effort = "low"
[model_presets.focus.subagents.plan]
model = "big-model"
effort = "xhigh"
```

| Need | How |
| --- | --- |
| List, check, switch | `/modelpreset`, `/modelpreset preview <name>`, `/modelpreset apply <name>` |
| Stop using it (main model and effort stay) | `/modelpreset off` |
| Keep the current choices under a name, or remove one | `/modelpreset save <name>`, `/modelpreset delete <name>` |
| Start new sessions with it | `/modelpreset default <name>`, `[agents] model_preset`, `HORON_AGENT_MODEL_PRESET` |
| Start one run or client with it | `horon run --model-preset <name>`, `horon --model-preset <name>` |

- A preset may also set the session targets: `roles = { swarm = "...", review = "..." }` (`swarm`, `review`, `judge`, `memory`, `ambient`).
- A preset value wins over `[subagents.<name>]` and the rest of the [subagent order](swarm.md#subagent-model-and-effort); what it leaves out follows that order.
- In `run` and `repl`, a model named for the launch (`--model`) wins over the preset for the main session, as does `run --thinking` for its effort. `horon --model-preset` applies the preset as `/modelpreset apply` does.
- `save`, `delete` and `default` change only their own keys in `config.toml`.
- Models must be in the active provider profile. An invalid preset changes nothing; a default preset that does not fit is skipped with a logged warning.

## Model roles

Roles live inside one profile and never select a second endpoint:

```toml
[providers.my-gw.roles]
plan = "my-planner"
aux = "my-cheap-model"      # compaction summaries, titles, memory extraction
judge = "my-judge"          # one bounded bool/choice/score call
image = "my-image-model"    # registers generate_image
```

`--role <name>=<model>` is a global launch flag (`horon --role plan=<model>` or `horon run --role plan=<model>`) that overrides one role for that launch.

`generate_image` posts to the same profile's `/images/generations` or `/images/edits` (with platform TLS and loopback proxy bypass), decodes `b64_json` including `data:<mime>;base64,…` URIs, and never silently fetches a second host when an endpoint returns a remote `url` instead—returning an error with that URL so you can fetch it explicitly.

## When a provider fails

After its own retries and the profile's `fallback_models`, a prompt the active profile cannot serve (rate limit, quota, credential, 5xx, overloaded, no connection) can go to another `[providers.<name>]` profile. The session then stays there; `/model <profile>:<model>` moves it back.

| `[provider]` key | Default | Effect |
| --- | --- | --- |
| `cross_provider_failover` | `countdown` | A client that shows questions, such as `horon-tui`, counts down 3 seconds before it resends, and `esc` refuses; any other attached client gets the error. `manual` never resends |
| `same_provider_account_failover` | `true` | A profile with the same endpoint and another credential comes first; `false` leaves it out |
| `autonomous_failover` | `false` | `true` lets `horon run`, subagents and turns without a client switch without asking |
| `autonomous_failover_max_attempts` | `3` | Unattended switches per prompt; `0` allows none |

`horon provider failover` lists the profiles in the order they are tried and why others are skipped. A refused request or an unknown model never switches.

## Behind a company network

- `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` apply to every request Horon sends. A model server, an MCP server or a memory backend on this machine (`localhost`, `127.0.0.1`, `::1`) is always reached directly.
- Certificates come from the trust store of the operating system. On Linux, `SSL_CERT_FILE` or `SSL_CERT_DIR` names another one.
- The daemon keeps the variables it was started with. Set them where it starts, then stop it with `horon server stop --force`; the next client starts it again.

## Effort

Effort maps per wire: `reasoning_effort` (Chat Completions), `reasoning.effort` (Responses), `output_config.effort` or `thinking.budget_tokens` (Anthropic), `generationConfig.thinkingConfig` (Gemini). In the TUI, `shift+tab` cycles the session's effort and the status line shows the chosen level at once. Words such as "think hard" in a prompt raise effort for that turn when `[features] effort_keywords` is on.

Anthropic thinking blocks are signed over the system prompt, the tools and the messages before them. When a compaction, an edited `AGENTS.md`, a new skill or another persona changed those, a current model refuses the blocks; the request is sent once more without them and they stay out from then on. The model loses that earlier reasoning, not the conversation.

On Chat Completions, DeepSeek and Kimi models get the `reasoning_content` of their earlier answers back, because a thinking conversation that uses tools is refused without it. Other models get it once their endpoint asks for it, and an endpoint that refuses the field stops getting it.

A `<think>…</think>` block at the start of a Chat Completions answer, as a local server without a reasoning parser sends it, counts as reasoning and not as part of the answer.

A request that is longer than the model takes is recognized by the words of the common hosted and local servers. The older messages make room and the turn goes on. When the refusal states a smaller window than the one assumed, as a local server with its own context size does, the session keeps to that window from then on. Set `context_window` to have it from the start.

When a server answers that the model takes no images, the request goes again with a note in the place of each image, and so do later requests to that model. The conversation keeps the images for a model that can read them. A model with `input = ["text"]` gets the note from the start.

## Through magpie

[magpie](https://usemagpie.ai) pools subscriptions and keys behind one local gateway. The Horon agent plugin puts Horon on magpie's Agents page. Type `github:horon-ai/magpie-horon-agent` into magpie's Plugins → "Have one in mind?", or:

```sh
magpie plugin add github:horon-ai/magpie-horon-agent
magpie horon <provider/model>
```

Picking a model writes a `magpie-plugin` profile (`openai-compatible`, the gateway's `/v1`, Horon's own gateway key, `session_header = "x-session-affinity"`, every model magpie offers) and makes it `default_provider`. A hand-written `[providers.magpie]` stays as it is. Switching it off restores the previous provider and main model. magpie's Library reaches Horon through `~/.horon/RULES.md`, `~/.horon/mcp.json` and `~/.horon/skills`.

For a [built-in subagent](swarm.md#subagent-model-and-effort), enter a model ID from `magpie models horon` in Agents → Horon → Settings or run `magpie horon subagent-scout <provider/model>`; set its reasoning level with `magpie horon subagent-scout-effort <none|minimal|low|medium|high|xhigh|max|inherit>`. This requires `horon agents set` support. The overrides stay in `[subagents.scout] model` and `effort` after disconnect. Clear a field or run `magpie horon subagent-scout default` (or `subagent-scout-effort default`) to remove it. Start a new session to use the change.

## Built-in profiles

43 OpenAI-compatible profiles are built in (`openrouter`, `zai`, `kimi`, `cerebras`, `ollama`, `lmstudio`, `nvidia-nim`, ...). `horon provider list` names them.

## When it fails

`[provider] stream_idle_timeout_secs` defaults to 180 seconds. `HORON_AGENT_STREAM_IDLE_TIMEOUT_SECS` overrides this base. High effort doubles it, xhigh triples it and max or swarm uses four times the base. Keepalives and usage updates do not reset it.

`[provider] max_retries` (or `HORON_AGENT_MAX_RETRIES`) limits attempts when a rate limit includes a retry hint. The default of 8 includes the first request. With 0 or 1 the agent sends the initial request only. A 5xx or connection error alone does not trigger this retry. Switching models or routes is a separate recovery path.

| Symptom | Fix |
| --- | --- |
| `Unknown provider profile '<name>'` | `default_provider` or `--provider-profile` names no `[providers.<name>]` table |
| `invalid base_url` | Use an absolute `https://` URL; plain `http` only for local or private hosts |
| Missing-key error | Export the variable the message names, or write it to `env_file` |
| 401 / 403 | Wrong key or wrong `auth` style for the endpoint |
| 404 | `base_url` lacks `/v1`, or the profile has the wrong `type` |
| Model not found | `-m`, `default_model` or `[provider] default_model` names an id the endpoint does not serve |
| No profile at all | The call stops before the network and names the missing table |

`horon provider diagnose --check` queries model lists for each profile.
