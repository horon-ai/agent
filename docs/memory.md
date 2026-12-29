# Memory

Memory is off in a new installation. Choose a backend with `horon config set memory.backend <kind>`. In the `wiki` backend each memory is one markdown page under `<home>/memory/wiki/` (the source of truth) with a SQLite index beside it that can always be rebuilt. It stores no embeddings, and only `recall` with a query can use the network (below).

## Scopes

| Scope | Holds | Visible to |
| --- | --- | --- |
| `project` | Memories of one working folder (keyed by its canonical path) | Sessions in that folder |
| `global` | User-level memories | Every session |
| `all` | Read-only union of both | — |

## The `memory` tool

| Action | Use |
| --- | --- |
| `remember` | Store a new memory (`content`, optional `category`, `tags`, `scope`) |
| `learn` | Store a lesson; `scope: "global"` for user-level; refused with `all` |
| `recall`, `search` | Find memories; `search` matches substrings with case and separators folded (`side-panel` finds `side_panel`), and shows the memories that hold single words of the query when none has all of it |
| `list` | Newest first |
| `update` | Change `content`, `category` or `tags` of one id in place; the id, creation time and links stay |
| `tag`, `link`, `related` | Organize and follow links between memories |
| `forget` | Delete one memory |

How `recall` with a `query` picks memories in the `wiki` backend:

| Key for `[agents] memory_jev_provider` | Result |
| --- | --- |
| None (`OPENROUTER_API_KEY`, `TYPESAFE_API_KEY`, `AIMLAPI_API_KEY` all unset) | Local keyword match: memories that hold a word of the query, most words first. Nothing leaves the machine |
| Set | The query and the memories of that scope go to that provider's Jev endpoint, which scores their relevance. A failed request is an error, not a keyword match |

Read one in full with `read memory://<id>`, or list with `read memory://` ([read-addresses.md](read-addresses.md)). `write` and `edit` never change memory.

## When to write a memory

| Write | Do not write |
| --- | --- |
| A preference the user stated | Facts the code or repository already shows |
| A correction the user made, so it is not repeated | One-off task details |
| A procedure that worked and will be needed again | Secrets or credentials |

## Command line

| Command | Purpose |
| --- | --- |
| `horon memory list\|search\|stats` | Inspect stored memories in the wiki store |
| `horon memory export <output> [--scope ...]` | Export to a file; recognizable credentials are masked, file mode `0600`, refuses FIFO/special targets |
| `horon memory import <file>` | Import a JSON file |
| `horon memory migrate [--dry-run]` | Import pre-wiki `memory/*.json` files (they are never modified) |

The `horon memory ...` family reads the **wiki store** (`<home>/memory/wiki/`)
regardless of `[memory] backend`. It does not inspect other backend stores,
including remote Hindsight banks. Use `/memory stats` or `/memory diagnose`
inside a session to inspect the active backend.

`horon volume export|import` backs up the memory wiki alone (`export` refuses FIFO/special targets); sessions, configuration and credentials are not in the file ([hosting.md](hosting.md)).

## Pluggable memory backends

Choose a memory backend with `[memory] backend` in `config.toml`, `HORON_AGENT_MEMORY_BACKEND` / `OMP_MEMORY_BACKEND`, `horon config set memory.backend <kind>`, or `/memory backend [global] <kind>` inside a session (`global` saves `[memory] backend` in `config.toml`). Select the backend in the Memory tab of `/settings` or pin it for a trusted repository with `[memory] backend` in `.horon/memory.toml`. Changing the project file requires a new `--trust-workspace` approval. Existing Wiki data remains available when upgrading.

For this session only, `/memory off` stops memory tools, recall and automatic extraction. `/memory on` restores the previous selection or uses Wiki when there is no configured backend. A persisted non-`off` `/memory backend <kind>` choice overrides `[features] memory = false` unless `managed.toml` locks `features.memory` or `memory.backend`. Both choices persist across restarts even on zero-message sessions, are inherited across forks and handoffs, and synchronize the session's memory tool surface across cold, headless, and ambient sessions. These commands preserve existing memories and the normal session history.

| Backend | Storage and behavior | Agent tools |
| --- | --- | --- |
| `wiki` | Markdown pages + SQLite FTS5 index under `<home>/memory/wiki/` | `memory` |
| `off` (fresh installation) | Disables memory prompt injection, extraction, and tools | none |
| `sharpshooter` | Rolling project notes (`architecture.md`, `product.md`, `style.md`, 120-line cap) under `<home>/memories/sharpshooter/<bank>/` with evidence-verified prompt extraction queue and periodic consolidation | none (prompt-injected) |
| `local` | Two-phase SQLite pipeline producing `MEMORY.md`, `memory_summary.md`, `skills/<name>/SKILL.md`, under `<home>/memories/`; earlier `learned.md` notes remain readable | none (project summary injected at startup) |
| `mnemopi` | Local SQLite BEAM store (`working`, `episodic`, `fact` tiers) under `<home>/memories/mnemopi/` with hybrid/polyphonic recall, sleep consolidation, and optional embeddings | `retain`, `recall`, `reflect`, `memory_edit`, `learn` |
| `hindsight` | Remote Hindsight HTTP bank client with durable local outbox (`0700`/`0600`, quarantine on 400/413/422 or 7-day expiry) and seeded/custom `<mental_models>` | `retain`, `recall`, `reflect`, `learn` |

ACP and RPC protocol sessions default memory to `off` unless `[memory] protocol_enabled = true` or `HORON_AGENT_MEMORY_BACKEND` / `OMP_MEMORY_BACKEND` is set. Subagents inherit their parent session's memory bank and tools without triggering background extraction or consolidation.

Mnemopi links promoted memories and extracted facts to their source. Editing the source updates its promoted copy and removes facts extracted from the old text. Forgetting the source removes those linked entries from recall. For older entries, Horon restores links only when the source can be identified unambiguously. Local reads both current session event logs and legacy snapshots. `/memory sync`, `/memory enqueue` and `/memory rebuild` all schedule summarization at the next Local session start.

For Mnemopi and Hindsight the three commands save only the messages that were not saved yet, so running them again stores nothing twice. Messages from before the backend was selected are left out.

Local skips messages written while memory was off. If a session changed projects, only the part belonging to its final project contributes to that project’s summary. When an older session lacks position metadata and shows a project change, Local skips it.

On first use, the default Mnemopi local embedder downloads the `minishlab/potion-base-2M` model and tokenizer (8.24 MB combined), verifies their SHA-256 hashes and caches them under `$HORON_HOME/models/potion-base-2M/`. Search uses words while the model is unavailable. Once it is ready, semantic queries also index earlier memories. Set `no_embeddings = true` to turn off vector search.

For semantic search in Korean and other languages, set `[mnemopi] embedding_variant = "multilingual"`. First use downloads the two files for `minishlab/blink-multilingual-64M` (267.65 MB combined). Set `llm_mode = "none"` to skip the language model call for fact extraction.

Hindsight uses the normalized Git origin to identify a repository, or the primary checkout path when there is no origin. To share a project across machines, map the default key from `/memory stats` on each machine to the same value in `[hindsight.project_ids]`. Both Hindsight and Mnemopi HTTP clients use the OS platform TLS trust store and bypass system proxies for loopback addresses (`localhost`, `127.0.0.1`, `::1`).

To reconnect an older Hindsight store, keep the original `api_url`, base bank and `scoping`. For `per-project-tagged`, set the mapping value to the text after `project:` in the old tag. For `per-project`, use the old identifier after `<base>-` in the bank name. This selects the original bank and its local outbox. Run `/memory sync` to send queued writes. If two repositories once shared that identifier, inspect the bank before reconnecting it. Set `HINDSIGHT_API_TOKEN` when the server requires a token.

### `read memory://` by backend

- `wiki`: reads one wiki page (`memory://<id>`) or lists pages (`memory://`).
- `mnemopi`: returns the full entry with YAML frontmatter for `memory://<id>`.
- `local`: reads files under the local memory root via `memory://root/<path>` (path traversal outside the root is refused).
- `hindsight`: refuses `memory://<id>` with `HINDSIGHT_UNADDRESSABLE` guidance pointing to `recall` and `reflect`.

### `/memory` slash commands

| Command | Action |
| --- | --- |
| `/memory` or `/memory view` | Show the memory payload currently injected into the session |
| `/memory status` / `on` / `off` / `toggle` | Check the active backend and the session permission separately, or toggle session memory |
| `/memory backend [global] <kind>` | Switch session backend (`global` also saves `[memory] backend` to `config.toml`) |
| `/memory stats` | Show backend counts, tier stats, or outbox status |
| `/memory diagnose` | Check backend storage, configuration, and reachability |
| `/memory queue` | Show Sharpshooter notes waiting to be merged |
| `/memory sync` / `enqueue` / `rebuild` | Merge Sharpshooter notes, save Mnemopi turns, flush Hindsight, or schedule a Local summary for the next session |
| `/memory clear` / `reset` | Clear backend state (Hindsight clears only this session’s cached recall and mental models) |
| `/memory mm list\|show\|refresh\|history\|seed\|delete\|reload` | Manage Hindsight mental models (interactive sessions only) |
