# SDKs and the harness API

`horon api-bridge` (alias `api`) serves the harness API, a framed protocol for programs that create, drive and watch sessions. The Rust SDK (`horon-agent-sdk`), the TypeScript SDK (`packages/sdk/typescript`) and the Python SDK (`packages/sdk/python`) are clients of it. The TypeScript and Python SDKs are not published to npm or PyPI; build them from the repository.

## Where it listens

| Setting | Endpoint |
| --- | --- |
| Default | `horon-agent-api.sock` in the runtime directory (named pipe on Windows) |
| `--api-socket <path>` | Another socket path |
| `--stdio` (Unix) | One connection on stdin/stdout, for SSH clients. Omit `--api-socket` and `--api-bind` |
| `--api-bind IP:PORT`, `HORON_AGENT_API_BIND`, `[harness_api] bind` | Also a TCP listener (flag beats environment beats file) |

## Connecting a client

For a local client, start `horon api-bridge` or use the SDK’s `launch` entry point. A local `connect` expects a listening bridge. Use `--api-socket` for the bridge endpoint. The global `--socket` selects the daemon behind it. For a host that needs the separate `horon rpc` protocol, see [rpc.md](rpc.md).

The SDK handles framing. A raw client sends one JSON object per line (64 MiB maximum including the newline). On TCP, send the bearer line first. For protocol 1.35, negotiate major version `1` and check `hello_ok.capabilities` before using optional features.

```json
{"v":1,"id":1,"req":"hello","min_version":1,"max_version":1,"client":"example/1"}
```

Match replies by `reply_to`. Subscribe to events before creating or attaching a session so initial events are visible. Ignore unknown fields and event kinds.

Only advertise `supports_permission_requests` when the client can answer `approval_pending`. Send `permission_response` with the event’s `session_id` and `request_id` and a `decision` of `allow`, `allow_always`, `allow_path`, `allow_folder` or `deny`. To show what is asked, use the event’s `summary` when it has one and otherwise the arguments of the call `tool_call_id` names; an older daemon sends neither. Questions use `supports_ask_requests` and `ask_response` instead. See [safety.md](safety.md) for approval modes.

In `list_sessions`, `has_parent: true` marks a stored child session, including a task or fork. `parent_session_id` identifies a swarm owner independently. Older bridges may omit `has_parent`.

## Exposing it over TCP

| Rule | Detail |
| --- | --- |
| Every TCP connection authenticates | The first line is `Authorization: Bearer <token>`; issue tokens with `horon api-credentials issue`, and `rotate`, `revoke`, `list` them |
| A non-loopback address needs TLS in front | Start with `--api-insecure-behind-proxy` (or `HORON_AGENT_API_INSECURE_BEHIND_PROXY=1`) only when a TLS-terminating proxy fronts it, and with at least one issued credential |
| Literal addresses only | `127.0.0.1:7946` or `[::1]:7946`; host names are refused; only `127.0.0.0/8` and `::1` count as loopback |
| Lifetime | A bridge with `--api-bind` does not exit with its parent or when idle; stop it with its supervisor |

## Credentials for model calls

There is no interactive login. `set_api_key(provider, key)` stores a key in the owner-only credential store; `notify_auth_changed(provider)` asks the daemon to re-read credential files after another tool logged in, with or without an attached session. The SDK never issues or refreshes OAuth tokens.

## What a client can do

Create, resume and delete sessions; send messages and soft interrupts; receive streamed events (text, tool calls, usage); read history and runtime info; set the model and effort; manage goals, approvals, packages and the durable runtime journal. See the request and event examples at https://agent.horon.ai/reference/protocol/harness-api.

| Case | Result |
| --- | --- |
| Run several sessions at the same time | One connection for each: a connection is on one session, and a create or an attach moves it. A request for another session is `unknown_session` |
| Attach while a turn runs | After the reply come the running response from its beginning and then the live events; `turn_done` comes when the turn ends |
| Send a message while another client's turn runs | It waits. The end of the other turn arrives as `turn_done` with `message_pending: true`; the turn of your message follows with its own `turn_done`. `run()` returns that one |
| Another client starts a turn in your session | `peer_user_message` with its `text` comes before the events of the turn. The sender does not get it |
| Another client clears or rewinds your session, or changes its model or effort | A `history` with the messages that remain (none after `clear`), or `model_info` |
| Delete a session a client is attached to | Refused as open; delete it after detaching (a reconnect grace of about 30 s applies) |
| A session id that stored nothing | `unknown session` |
| Read a stored session without attaching | `peek_session` returns its last messages; `get_history_page` pages through all of them |
| `clear` or `rewind` during a turn, or to an index that does not exist | An error, and nothing changes |
| The daemon stopped behind a running bridge | The next `hello` starts it again; when that fails, `hello` is refused with the reason |
| SDK tool selection | `session_search` and `swarm` require explicit opt-in. With an `enabled` list, `core` sends allowed tools eagerly and `full` keeps non-core tools deferred ([tools.md](tools.md)) |
| `runtime_command` `resources` | The processes this session's tools started, each with its CPU and memory share of the machine; answered during a turn, an error from an older daemon |

## Change only the attached session

To suggest a title, send `set_initial_title` with `session_id` and a nonblank `title`. The daemon leaves custom titles, saved labels, child sessions and workers alone. Only a change emits `session_renamed`. If an older bridge rejects the request, skip the suggestion. Retrying with `rename_session` could overwrite the user's title.

Check for `runtime_commands`, then send `runtime_command` with the session ID and the following `command` and `args` values. A single value such as `["ko"]` or `["Asia/Seoul"]` saves a global default.

| `command` | Inspect | Override this session | Return to the global setting |
| --- | --- | --- | --- |
| `language` | `[]` | `["session","ko"]` | `["session","reset"]` |
| `timezone` | `[]` | `["session","Asia/Seoul"]` | `["session","clear"]` |
| `persona` | `[]` | `["session","mira"]` or `["session","project:repo"]` | `["session","reset"]` |

Read `data.effective` in `runtime_command_result`. `auto` selects host detection. For `persona`, read `data.active`; `["use","mira"]` saves the default, and the change applies from the session's next turn ([persona.md](persona.md)). For persistent defaults, see [configuration.md](configuration.md).

`loop` repeats a prompt in the session: `["10m","x6","check the deploy"]` starts one, `[]` lists them, and `["stop"]` or `["stop","<id>"]` ends them. `data.loops` holds `id`, `prompt`, `next`, `every_secs`, `until` and `runs_left` of each ([turns.md](turns.md)).
