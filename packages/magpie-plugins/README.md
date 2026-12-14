# magpie plugins for Horon

Plugins that connect Horon to [magpie](https://usemagpie.ai), the local
gateway that pools model subscriptions and keys for every agent. Each folder is
one plugin package in the shape of
[magpie-community/plugins](https://github.com/magpie-community/plugins).

| Package | Kind | What it does |
| --- | --- | --- |
| [`agent-horon`](agent-horon/) | agent | Horon on magpie's Agents page: pick its model there, and give it the Library's instructions, MCP servers and skills |

Add one from this checkout:

```sh
magpie plugin add ./packages/magpie-plugins/agent-horon
```

Test them all with [Bun](https://bun.sh):

```sh
cd packages/magpie-plugins && bun test
```

CI runs the same command in the `TypeScript SDK` job whenever a file here
changes.
