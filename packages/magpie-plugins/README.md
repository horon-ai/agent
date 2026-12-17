# magpie plugins for Horon

Plugins that connect Horon to [magpie](https://usemagpie.ai), the local
gateway that pools model subscriptions and keys for every agent. Each folder is
one plugin package in the shape of
[magpie-community/plugins](https://github.com/magpie-community/plugins).

| Package | Kind | What it does |
| --- | --- | --- |
| [`agent-horon`](agent-horon/) | agent | Pick Horon's main model, set [per-subagent models](agent-horon/README.md#subagent-models) and share Library instructions, MCP servers and skills |

Add Horon in magpie by typing `github:horon-ai/magpie-horon-agent` into Plugins
→ "Have one in mind?", or from a terminal:

```sh
magpie plugin add github:horon-ai/magpie-horon-agent
```

magpie installs a plugin from a repository's root only, so
`.github/workflows/magpie-plugin-mirror.yml` copies `agent-horon` to the root of
[horon-ai/magpie-horon-agent](https://github.com/horon-ai/magpie-horon-agent) on
every `dev` push that changes it. Edit the plugin here, never in the mirror.

Test them all with [Bun](https://bun.sh):

```sh
cd packages/magpie-plugins && bun test
```

CI runs the same command in the `TypeScript SDK` job whenever a file here
changes.
