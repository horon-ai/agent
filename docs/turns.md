# Turns

A turn starts with a message and ends when the model answers without calling more tools, or when something stops it.

## How a turn proceeds

1. The request carries the system prompt, the session's history and the tool list fixed for the session.
2. The model streams text and tool calls. Calls in one response are grouped; read-only calls may run together, and results return in request order.
3. Tool results go back to the model; repeat until it stops calling tools.

## When it stops early

| Situation | What Horon does |
| --- | --- |
| Rate limit, context limit, incomplete or empty response | Retries or continues within caps (`[features] turn_recovery = conservative`; `aggressive` or `off` change it) |
| The provider cut the answer short and no continuation is left (output limit, `RECITATION`, no capacity) | The turn ends with the partial answer and a notice that says it may be incomplete |
| The model calls a tool the session does not have, does not allow, or that plan mode refuses | The call gets an error result and the turn goes on. Three rounds in a row with nothing but such or malformed calls end it with `Invalid tool calls:` |
| The configured model fails and a fallback is set | Moves to the fallback for this turn and restores the session model later |
| `horon run` stops on a guardrail, the loop guard, `length`, or an empty turn | Exits `1` |
| You want to steer a running turn | Send a message: it joins the turn at the next boundary (after the running tool calls, or when the model stops) without cancelling it. In the TUI, `ctrl+q` or a `=>` prefix waits for the turn to end instead, an empty `enter` stops the turn and delivers the queue now, and `esc` stops it and returns queued messages to the editor |
| You want to stop it | `ctrl+c` (hard cancel) |
| A failed turn should continue | `/retry` or `alt+r` |

## The loop guard

| Same call (same tool, same arguments) in one turn | Result |
| --- | --- |
| 3rd time | Runs, with a warning |
| 4th time and later | Refused, not run |
| Refused twice for the same signature | The turn ends |
| A repeating cycle of calls | Warned, then refused, then the turn ends |
| `undo`, `redo` and status reads such as `wait` | Never refused, because each identical call can answer differently; the turn ends after 24 in a row |

Change the arguments (another file, another query) or the approach instead of retrying. For `toolbox run` without `args`, see [tools.md](tools.md).

## Context

| Need | How |
| --- | --- |
| Summarize older history in place | `/compact`, or automatic at the threshold; the summary uses the `aux` role model when set. A `horon run` that answered while a summary is being written waits up to 60 s for it (`--max-time` still counts, Ctrl-C skips it) |
| Start the next turn from a clean context, keeping notes | `context_notes` to write notes, then `new_context` (needs `[tools] context_notes`) |
| Mark a point and fold back to it | `checkpoint`, then `rewind` with a `report` of what was learned (`dry_run: true` previews without queuing) |
| Read what compaction removed | `read history://current` or `conversation_search` |

Old large tool results are shortened in batches once the prompt cache has gone cold, so the cache is not broken every turn.

Automatic structured compaction starts above the prompt budget, not at equality. The default reserves the larger of 16,384 tokens and 15% of the window and caps the trigger at 690,000. Small windows fall back to 15% when the default would leave too little room. Set `[compaction] threshold_tokens` for a fixed trigger or `threshold_percent` for a percentage. The recent tail defaults to 20,000 tokens and shrinks to leave space for the summary. The running turn stays whole while it fits; a longer one is cut between two tool rounds, never between a call and its result, and the summary then ends with your message word for word (up to 8 KiB). `summary_max_tokens` sets its output budget. See [oh-my-pi-parity.md](oh-my-pi-parity.md).

## Effort and model switching

- `shift+tab` or `/effort` sets the session's reasoning effort. Prompt words like "think hard" raise it for one turn (`[features] effort_keywords`).
- `[prewalk] enabled = true` with `into = "<model>"` or `"role:<name>"` plans on the session model, then switches once to the execution model.
- `/fast`, `/advisor`, `/trim`, `/memory` (`view`, `status`, `on`/`off`/`toggle`, `backend [global] <kind>`, `stats`, `diagnose`, `queue`, `sync`, `enqueue`, `rebuild`, `clear`, `reset`, `mm`), and `/plan` (`on`, `off`, read-only `status`/`review`, `approve`, `reject`) persist per-session choices across restarts and forks (`horon run --plan` is run-scoped).
- `[autoreview] enabled = true` (or `/autoreview on`) launches an asynchronous, non-blocking read-only review after any turn that edited files with the file tools (`ReviewSlot` runs one review at a time per session without holding the agent lock, naming up to 40 changed files).
- `[features] stream_rules = true` evaluates text `[[stream_rules]]` on blocking `horon run` and `horon repl` turns as well as streaming sessions.

## Goals and todos

- `todo` keeps the session's task list. Send the plan once as `todos`, then only what changes: `{"update": [{"id": "2", "status": "completed"}]}`. `{}` returns the list. `horon run` continues up to 6 extra turns while todos stay unfinished.
- `goal` (`create`, `list`, `show`, `resume`, `update`) keeps a durable objective. An active goal continues the run turn after turn up to a cap; `budget_tokens` stops it when the session's spend reaches the budget.

## Work through the night

| Need | Do this |
| --- | --- |
| Go on with a task while you are away | `/overnight 8h finish the parser`: a second session works on it and writes a report at the target time |
| See how it is going | `/overnight status`, `/overnight log`, `/overnight review` |
| Stop it | `/overnight cancel`: ends the running turn and its command |

- Two turns in a row without a tool call mean that nothing is left to do. The next one then waits 5 minutes, later 10, 20 and at most 30, and the run ends after its report.
- When the provider fails during the night, the run waits in the same way and tries again until the target time. A run whose first turn fails ends at once.
- The run lives in the server. It does not go on after the server restarted, and its status then says `failed`.

## Repeat a prompt or run it later

| Need | Do this |
| --- | --- |
| Repeat a prompt in this session | `/loop 10m check the deploy`: at once, then every 10 minutes. The interval is `90s`, `10m`, `2h` or `1d`, one minute at least; without one it is 10 minutes. |
| Only a few times | `/loop 10m x6 check the deploy` |
| See the loops of this session | `/loop` |
| Stop | `/loop stop` for all of them, `/loop stop <id>` for one. A turn that is running goes on. |
| Let the agent do it | The `schedule` tool: `wake_in_minutes` or `wake_at` runs a task once (a time that is over is refused), `every_minutes` repeats it, `action: "cancel"` ends it. The agent can end a loop itself when it has nothing left to do. Each run starts with a line that names the task or loop behind it. |

- A loop belongs to the daemon: it goes on after the client closed and after the daemon restarted, and headless scheduled items can still deliver to closed sessions while ambient-targeted due tasks wake the ambient runner instead of a user session. It ends after 7 days, after its last run, or with its session.
- It never interrupts. When its session is at work, it waits until the turn is over, and runs it missed are not made up for.
- Every run is a normal turn: it costs tokens, and a tool that asks for approval asks ([safety.md](safety.md)).

## JSON answers

`horon run --output-schema <SCHEMA|@FILE> "<message>"` prints only a JSON value that matches the schema; `--json` and `--ndjson` carry it as `structured_output`. The model submits it with `yield` and gets the validation errors when it does not match. The run exits `1` when no value matches after three retries, when the model reports it cannot finish, or when the schema itself is unusable.

## Spend limits

`horon run --max-cost <USD>` stops at that estimated spend (an unpriced remote route is refused up front); `--warn-cost <USD>` warns once on stderr.
