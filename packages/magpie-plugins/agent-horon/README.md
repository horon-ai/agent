# @horon-ai/magpie-agent-horon

Horon as a [magpie](https://usemagpie.ai) agent. magpie has no setup of its own
for Horon; with this plugin Horon is on magpie's Agents page like the agents
magpie ships with: pick one of magpie's models in its row, and tick Horon for
the Library's instructions, MCP servers and skills.

```sh
magpie plugin add ./packages/magpie-plugins/agent-horon   # a folder is loaded where it is
magpie horon group/my-plans                                # or pick it on the Agents page
```

The package is not on npm yet, so add it from a checkout of this repository.
Keep that folder: magpie loads the plugin from it.

## What magpie writes

Picking a model writes a `magpie-plugin` profile into `~/.horon/config.toml` and
makes it the default:

```toml
[provider]
default_provider = "magpie-plugin"
default_model = "group/my-plans"

[providers.magpie-plugin]
type = "openai-compatible"
base_url = "http://127.0.0.1:3425/v1"
api_key = "magpie-horon"
session_header = "x-session-affinity"
default_model = "group/my-plans"
models = [{ id = "group/my-plans", reasoning = true, context_window = 1048576, input = ["text", "image"] }]
```

- The profile speaks Chat Completions; magpie's gateway translates it for every
  vendor, the way it does for omp.
- `api_key` is Horon's own gateway key, so Usage counts Horon's requests under
  Horon. `session_header` lets magpie keep one upstream conversation per Horon
  session.
- `models` lists every model magpie offers Horon, so `/model` in Horon can
  switch between them: the context window when magpie knows it, image input
  for models that read images, and `/effort` for models with reasoning levels.
- The Effort field on the row sets the level the gateway asks when Horon names
  none.

Your other profiles, comments and settings stay, a `[providers.magpie]` you
wrote by hand included: the plugin's profile has a name of its own because
magpie cannot rewrite a profile whose models are `[[…models]]` tables. Picking
Horon's own model again, or switching it off, puts every key back as it was and
takes `[providers.magpie-plugin]` out. Horon reads `config.toml` when a session
starts: start a new session after a change.

## The Library

| Item | Where Horon reads it |
| --- | --- |
| Instructions | `~/.horon/RULES.md`, between magpie's marker lines; Horon applies this file to every session |
| MCP servers | `~/.horon/mcp.json`, under `mcpServers`, beside your own |
| Skills | `~/.horon/skills/<name>`, linked from the Library |

## Limits

- The plugin edits `~/.horon` only. A `HORON_HOME` elsewhere is not followed.
- A running `horon serve` keeps the sessions it has open; new sessions use the
  new model.

How agent plugins work: [usemagpie.ai/docs/plugins#agents](https://usemagpie.ai/docs/plugins#agents).
