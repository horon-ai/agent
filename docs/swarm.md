# Choosing subagents and swarm mode

Use `task` by default for subagents, including parallel assignments and [IRC](irc.md). Give each child a unique `name` and a `task`. They share the workspace, so keep writes disjoint. See [independent child tasks](oh-my-pi-parity.md).

Use `swarm` only on explicit user command. `/effort swarm` and `/effort swarm-deep` select orchestration for persistent workers, isolated worktrees or task graphs. `horon run` starts a daemon on demand for a swarm request.

Outside those modes, `[agents] swarm_delegation` controls automatic `task` guidance. `auto` keeps small, cohesive work inline and delegates independent work or broad exploration. `eager` favors delegation for multi-step work. `off` omits the guidance. `HORON_AGENT_SWARM_DELEGATION` overrides it per process.

## Common tasks

| Need | Call |
| --- | --- |
| One child | `swarm` `action: "spawn"` with `label`, `initial_message` (or `prompt`), optional `agent`, `model`, `effort`, `isolation`, `output_schema` |
| Several children in one call | `action: "spawn_many"` with `tasks: [{label, initial_message, ...}]` and optional shared `context`; labels must be unique |
| What is running | `action: "list"` or `"status"`; `/swarm` in the terminal client |
| Wait for children | `action: "await_members"` (wakes you with the reports; with `wake: false` the user sees them and you have them at the next turn), or `wait` `wait` |
| Read a finished child's result | `read agent://<id>` or `read history://<id>` |
| Talk to a child | `action: "message"`, `"dm"`, `"broadcast"`, or the `irc` tool ([irc.md](irc.md)). Name it by `label`, friendly name or session id |
| Stop or clean up | `action: "stop"`, `"cleanup"` |
| Named roles available | `action: "list_agent_defs"`, or `horon agents` |
| Models a child can use | `action: "list_models"` |

## Isolation

| `isolation` | The child works in |
| --- | --- |
| `none` | The same folder as the parent |
| `worktree` | Its own git worktree |
| `clone` | Its own clone |

Use `worktree` or `clone` when children edit files in parallel. `clone` needs a file system with copy-on-write copies (APFS, Btrfs, XFS); elsewhere the spawn says so and `worktree` is the choice.

`iso_apply` says what happens to the child's work when it ends:

| `iso_apply` | Result |
| --- | --- |
| `apply` (default) | Its changes are committed and merged into the branch you are on. A conflict stops the merge and keeps the checkout |
| `keep` | The checkout and its branch stay for you to look at |
| `drop` | The checkout is removed, unless it has uncommitted changes |

## Model a child runs

| Spawn says | Child uses |
| --- | --- |
| Nothing | The parent's provider profile and model, including gateway route ids |
| `model: "<id>"` | That model on the parent's profile |
| `model: "<profile>:<id>"` | That profile and model |

If the inherited model cannot be used, the error names the model and inherited profile and says to pass `model` as `<profile>:<id>`.

## Named agent definitions

A `task` assignment or a spawn can say `agent: "<name>"` instead of restating a role. Precedence is `project > user > bundled`: `<workspace>/.horon/agents/*.md` first (trusted workspaces only for listings and the fallback), `~/.horon/agents/*.md` second, and eight built-in roles compiled into the binary third:

| Built-in role | Purpose | Default tools / effort |
| --- | --- | --- |
| `default` | Fallback for work no other role fits; runs when `agent` is omitted, is `task`, or names no definition | Every child tool; parent's effort |
| `plan` | Read-only planner that returns ordered, verifiable steps | `read`, `ls`, `agentgrep`, `ast_grep`, `lsp`, `web_search`, `webfetch`, `horon`, `irc`; `effort: high` |
| `memory` | Saves, updates and tidies long-term memory | `read`, `ls`, `agentgrep`, `context_notes`, the active memory backend's tools, `irc`; `effort: low` |
| `worker` | Implements an agreed plan or a well-scoped change and verifies it | Every child tool; parent's effort |
| `reviewer` | Independent bug, regression, and test-gap reviewer (no edits) | `read`, `agentgrep`, `ls`, `ast_grep`, `lsp`, `bash`, `irc`; `effort: high` |
| `tiny` | Small mechanical edits and quick lookups | `read`, `ls`, `agentgrep`, `edit`, `replace`, `write`, `apply_patch`, `bash`, `irc`; `effort: low` |
| `scout` | Read-only codebase investigator (`path:line` evidence) | `read`, `agentgrep`, `ls`, `ast_grep`, `lsp`, `web_search`, `webfetch`, `irc`; `effort: low` |
| `security-reviewer` | Read-only trust-boundary, injection, and secret auditor | `read`, `agentgrep`, `ls`, `ast_grep`, `lsp`, `irc` |

Memory tools reach only a role that lists them, so `default` and `worker` do not get them. A `task` role that names no definition runs as `default`, and its result row says `requested_agent`; a definition file that cannot be read still fails the call. A `swarm` spawn with an unknown name fails as before.

Custom definitions are Markdown files with YAML frontmatter that replace any lower-tier role of the same name:

```markdown
---
name: reviewer
description: Reviews a diff for bugs
tools: read, agentgrep, bash
model: my-model
effort: high
---
You review the change you are given and report concrete defects.
```

`tools` names whole tools and resolves other-agent tool names (`Read`, `Grep`, etc.); without the line, or with `*`, the role gets every child tool. It intersects with any restricted base profile without widening it, and a limited role or consult session also rejects SDK `ConfigureTools` overlay widening. A role whose list names no tool that exists fails the call. `disallowedTools` (aliases `disallowed_tools`, `disallowed-tools`), from a definition written for Claude Code, takes tools away: `Bash` takes every tool that runs a command (`bash`, `monitor`, `eval`, `debug`), `Edit` and `Write` every tool that changes files that way, and `mcp__<server>` (or `mcp__<server>__*`) every tool of that server by canonical `(server, raw)` identity without hyphen/underscore collisions; it also gates `mcp` management actions and refuses ad-hoc stdio `mcp connect` with `command` when `bash` is disallowed. A `model` of `sonnet`, `opus`, `haiku` or `fable` (with an optional `[1m]` suffix such as `sonnet[1m]`, case-insensitive) matches an exact provider entry first or selects the newest Claude model of that family from the session's provider catalog (ranking version, date, and revision, including Bedrock IDs); without one, the choice is left to the next layer, in the end the parent's model. Copied definitions carry `definition_note` on both `task` result rows and detached start rows for unread frontmatter keys (while silently ignoring `color`, `version`, `license`, `author`, `metadata`), and `horon agents` and `/subagents` show `without` and `notes` rows.

Explicit spawn arguments override the definition. Both `swarm` `action: "list_agent_defs"` and `horon agents` label each entry's scope (`project`, `user`, or `bundled`).

## Subagent model and effort

Each child runs on the first value set in this order; `inherit` at any step stops there and keeps the parent's value:

| Order | Source | Set with |
| --- | --- | --- |
| 1 | The session's model preset: `subagents.<name>`, then `subagents.all` | `/modelpreset apply <name>` ([providers.md](providers.md#model-presets)) |
| 2 | `[subagents.<name>] model` / `effort` in `config.toml` | `horon agents set <name> --model m --effort e`, `/subagents set <name> model m` |
| 3 | The definition's `model` / `effort` frontmatter | `horon agents edit <name> --model m` |
| 4 | The session's subagent model | `/subagent_model <model>` (model only) |
| 5 | `[agents] task_model` / `task_effort` | `horon agents set all --model m --effort e` |
| 6 | The parent session's model and effort | (nothing set) |

- A model can be a model id or `role:<default|plan|aux|judge>`, resolved through the active provider profile's roles.
- An effort the model does not offer moves to the strongest level it offers at or below the request (its lowest level when none is at or below); a model with no selectable level keeps the parent's effort.
- A model the provider refuses runs the child on the parent's model; the result row's `model_note` and the progress line (`fallback from <model>`) say so.
- A `task` result row carries `agent`, `model` and `effort` (a detached start row carries `configured_model` and `configured_effort`). The terminal's `Subagents` panel shows `name (role · model · effort)`.
- `swarm` spawns with an `agent` name apply the same preset and `[subagents.<name>]` values; explicit `model` and `effort` arguments still win.

## Managing subagents

| Need | Command line | Inside a session |
| --- | --- | --- |
| List roles with model, effort and where each comes from | `horon agents [list] [--json]` | `/subagents` |
| Show one role and its prompt | `horon agents show <name>` | `/subagents show <name>` |
| Create a role | `horon agents create <name> --description d (--prompt p \| --prompt-file path) [--tools a,b] [--model m] [--effort e] [--project]` | `/subagents create <name> <description>` (the description is also the first prompt) |
| Change a role | `horon agents edit <name> [--description d] [--prompt p \| --prompt-file path] [--tools a,b\|all] [--model m\|default] [--effort e\|default]` | `/subagents edit <name> <description\|prompt\|tools\|model\|effort> <value>` |
| Rename or delete a custom role | `horon agents rename <old> <new>`, `horon agents delete <name>` | `/subagents rename <old> <new>`, `/subagents delete <name>` |
| Restore a built-in | `horon agents reset <name> [--project]` | `/subagents reset <name>` |
| Set model or effort | `horon agents set <name\|all> [--model m\|inherit\|default] [--effort e\|inherit\|default]` | `/subagents set <name\|all> model\|effort <value>` |

- Editing a built-in writes a copy to `~/.horon/agents/<name>.md` (or the project with `--project`) that shadows it; `reset` removes that copy and the role's `[subagents.<name>]` settings. Built-ins cannot be renamed or deleted.
- `task`, `all` and `inherit` are reserved names. A name is lowercase letters, digits, `-` and `_`.
- After an upgrade, an existing `~/.horon/agents/` or project file named `default`, `plan`, `memory`, `worker` or `tiny` shadows the new built-in of that name. To keep it under another name, move the file and change its `name:`; `horon agents reset <name>` deletes it and restores the built-in.
- `set`, here and in `/subagents`, changes only that role's keys in `config.toml`, like other commands that save settings: comments and the rest of the file stay.
- The root session's delegation guidance names the core roles and up to 16 custom roles with one-line descriptions; project roles appear only in a trusted workspace.

## Shared context

| `spawn_many` task | Where the child gets `context` |
| --- | --- |
| Has a message (`initial_message` or `prompt`) or an `agent` with a role prompt | Its system prompt, as `# Shared Context`: on every request, after compaction and restart too |
| Has neither | Its first message |

- Limit: 16 KiB after trimming. A larger `context` fails the call before any child starts.
- `[tools] secrets_mode`: `obfuscate` masks credentials in it, `block` refuses them.
- A split, fork or transfer of the child keeps it, a conversation clear and `session delete` remove it.
- It is stored in `$HORON_HOME/spawn-context/<session>.md` and does not move with a session to another machine.

## Plans and task graphs

For larger work a coordinator can run a plan: `propose_plan`, `approve_plan`/`reject_plan`, `run_plan`, `plan_status`, `assign_task`/`assign_next`/`fill_slots`, `expand_node`, `complete_node`, `inject_gap`. Children report with `report`; the parent reads `summary`. Within an agent turn, `summary` can also read its own recent tool calls (pass its session ID or `current`), even before it joins a swarm. Reading another session still requires membership. A hard cap on live members prevents runaway fan-out.

## Rules for the parent

- Give each child a self-contained task: the child does not see the parent's conversation.
- Do not hand out the same files to two children without isolation.
- Verify children's claimed results before reporting them.
