# Tools

## How a session gets its tools

A session resolves one load tier per tool at start and keeps it until the session ends.

| Tier | Meaning |
| --- | --- |
| `essential` | Schema sent in every request; call it directly |
| `discoverable` | Named in the system prompt's `# Additional tools` list; reach it through `toolbox` |
| `off` | Not available |

In a default `core` root session, these twelve tools are eager: `read`, `write`, `edit`, `apply_patch`, `bash`, `ls`, `agentgrep`, `todo`, `task`, `wait`, `web_search`, `webfetch` (plus `eval` when Python is on `PATH`, plus `toolbox`). Other enabled built-ins and deferred user-installed package tools are listed by name behind `toolbox`. MCP discovery can also be eager. Mode-specific tools require their own session or client, such as an A2UI renderer.

| Profile | What the model gets |
| --- | --- |
| `core` (default) | Eager tools above and a `toolbox` index for the rest |
| `full` | Every built-in tool; non-core ones as deferred definitions |
| `acp` | Default for `horon acp`; every allowed tool eager, no list |
| `minimal` / `lite` | A small eager set |
| `none` | No tools |

An explicit `[tools] enabled` allow-list or a `core` session with an SDK `enabled` list also sends every allowed tool eagerly with no list (under `full`, an SDK `enabled` list keeps deferring non-core tools).

## Using `toolbox`

| Action | Use |
| --- | --- |
| `{"action":"list"}` | Names and one-line descriptions of the listed tools |
| `{"action":"describe","tool":"ast_grep"}` | Full schema and a call example |
| `{"action":"run","tool":"ast_grep","args":{"pattern":"foo($A)","lang":"python"}}` | Run it; the tool's own arguments go inside `args` |

| Case | What happens |
| --- | --- |
| Arguments written beside `action` instead of inside `args` | Read as `args` |
| `args` sent as a JSON string | Parsed as an object |
| `args` missing, the tool has no required field | Runs with `{}` |
| `args` missing, the tool needs fields | Refused with the required fields, an example and the schema; from the next request that tool is sent directly with its own schema |
| The same failing call repeated | The loop guard refuses it after a few identical tries ([turns.md](turns.md)) |

The listed set is fixed at the first request and survives `/clear`; only the promotion above changes it.

## Built-in tools

| Tool | Purpose | Page |
| --- | --- | --- |
| `read`, `write`, `edit`, `replace`, `apply_patch`, `ast_edit`, `undo`, `redo`, `ls` | Read and change files | [editing.md](editing.md) |
| `agentgrep`, `ast_grep`, `lsp`, `web_search`, `webfetch`, `browser`, `session_search`, `conversation_search` | Find code, text, web pages, past work | [search-and-web.md](search-and-web.md) |
| `bash`, `wait`, `monitor`, `eval`, `debug`, `codemode`, `batch` | Run commands and programs | [shell.md](shell.md) |
| `todo`, `goal`, `schedule`, `context_notes`, `new_context`, `checkpoint`, `rewind` | Track work, do it later or repeatedly, and manage context | [turns.md](turns.md) |
| `ask` | Ask the user a question with options | [safety.md](safety.md) |
| `manage_skill` | Create and edit skills | [skills.md](skills.md) |
| `mcp`, `mcp_search`, `mcp_call` | MCP servers and their tools | [mcp.md](mcp.md) |
| `memory` (`wiki`) / `retain`, `recall`, `reflect`, `memory_edit`, `learn` (`mnemopi`, `hindsight`) | Durable memories (per `[memory] backend`) | [memory.md](memory.md) |
| `task` | Default subagents for independent work and live IRC | [oh-my-pi-parity.md](oh-my-pi-parity.md) |
| `swarm` | Explicit swarm coordination and task graphs | [swarm.md](swarm.md) |
| `irc` | Messages between agents of one daemon | [irc.md](irc.md) |
| `generate_image` | Images through the profile's `image` role (registered only when the profile has one; `[tools] generate_image = false` removes it) | [providers.md](providers.md) |
| `horon` | Search these docs; read one with `read horon://<page>` | [read-addresses.md](read-addresses.md) |

## Arguments the tools forgive

- An empty string for an optional argument (`""` or spaces) counts as omitted: `bash` `name`/`notify_pattern`, `agentgrep` `path`/`glob`/`type`/`file`, `edit` `move_to`/`end_anchor`, `edit` shorthand next to `edits`.
- API namespace prefixes (`functions.`, `default_api.`, `default_api:`) are stripped automatically, and old or other-agent tool names resolve to Horon's built-ins: `horon_agent_docs`/`documentation` → `horon`, `bg` → `wait`, `hashline_edit`/`Edit`/`edit_file`/`file_edit`/`MultiEdit`/`multiedit`/`multi_edit` → `edit`, `multi_tool_use.parallel` → `batch`, `Task`/`Agent`/`subagent`/`task_runner` → `task`, `Read`/`read_file`/`view_file`/`view`/`file_read` → `read`, `Write`/`write_file`/`create_file`/`write_to_file`/`file_write` → `write`, `Patch`/`patch` → `apply_patch`, `Bash`/`shell`/`shell_exec`/`run_shell_command`/`execute_command`/`exec_command`/`run_command`/`run_terminal_cmd`/`run_in_terminal` → `bash`, `LS`/`list_dir`/`list_directory`/`list_files` → `ls`, `Grep`/`grep`/`file_grep`/`grep_search`/`search_file_content` → `agentgrep`, `WebFetch`/`web_fetch` → `webfetch`, `WebSearch`/`websearch` → `web_search`, `Skill`/`skill`/`skill_manage` → `manage_skill`, `TodoRead`/`TodoWrite`/`todo_read`/`todo_write`/`todos` → `todo`, `AskUserQuestion`/`ask_user` → `ask`, `ScheduleWakeup` → `schedule`, `Initiative` → `goal`, `communicate` → `swarm`. `[tools] disabled`, `[tools.load_mode]` and SDK `enabled`/`disabled` lists accept these aliases too.
- Unaliased external tool names return targeted counterpart hints when the target tool is available: `Glob`/`FileSearch`/`FindFiles` (`agentgrep` `find`), `CodebaseSearch`/`SemanticSearch` (`agentgrep` `locate`), `BashOutput`/`TaskOutput`/`AgentOutput`/`GetTerminalOutput` (`wait` `output`), `KillShell`/`KillBash`/`TaskStop` (`wait` `cancel`), `UpdatePlan` (`todo`), and `EnterPlanMode`/`ExitPlanMode` (`submit_plan` or `ask`).
- Malformed arguments with an obvious fix are repaired before the call runs, and settled argument names are preserved even if a later repair pass fails. Supported repairs include neighbouring argument names (`path`/`filePath`/`absolute_path`/`dir_path`, `old_str`/`old_text`, `new_str`/`new_text`, `contents`/`file_text`, `cmd`, `workdir`/`working_directory`/`working_dir`, `description`/`explanation` → `intent`, `is_background` → `run_in_background`, `prompt` → `task`, `subagent_type`/`agent_type` → `agent`, `multiSelect` → `multi`, `input`/`patch`/`diff` → `patch_text`, `q`/`search_query`/`search_term` → `query`), single-item wrapping (`{prompt, subagent_type}` → `tasks: [...]`, `{question, options}` → `questions: [...]`), and shell array unwrap (`["bash", "-lc", script]`).
- Per-tool external call shapes also work: `batch` accepts `{tool_uses: [{recipient_name, parameters}]}`, `ask` accepts string option arrays (`["a", "b"]`), `monitor` infers omitted `action`/`kind` as create, `ast_edit` accepts a single top-level `pattern`+`rewrite` (and hints toward `ast_grep` when `paths` receives a glob), `ast_grep` takes `path` or `paths` (string or array, including globs), `manage_skill` accepts `content` for `body`, and `agentgrep` translates `-n`, `-i`, `-A`, `-B`, `-C`, `output_mode`, `head_limit`, no-op `offset: 0`, and `multiline: false`, retries zero-match literal queries as regex when `regex` was unset, and appends `searched_note` on zero matches.

## Changing the tool set

`[tools] disabled = ["name"]` removes a tool. `[tools.load_mode] name = "essential"|"discoverable"|"off"` overrides its tier. `toolbox = "off"` turns listing off so every reachable tool is eager. Each optional tool also has its own switch ([configuration.md](configuration.md)).
