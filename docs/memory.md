# Memory

Memory keeps facts, preferences and lessons across sessions. Each memory is one markdown page under `<home>/memory/wiki/` (the source of truth) with a SQLite index beside it that can always be rebuilt. No embeddings, no network.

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
| `recall`, `search` | Find memories; `search` matches substrings with case and separators folded (`side-panel` finds `side_panel`) |
| `list` | Newest first |
| `update` | Change `content`, `category` or `tags` of one id in place; the id, creation time and links stay |
| `tag`, `link`, `related` | Organize and follow links between memories |
| `forget` | Delete one memory |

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
| `horon memory list\|search\|stats` | Inspect stored memories |
| `horon memory export <output> [--scope ...]` | Export to a file; recognizable credentials are masked, file mode `0600` |
| `horon memory import <file>` | Import a JSON file |
| `horon memory migrate [--dry-run]` | Import pre-wiki `memory/*.json` files (they are never modified) |

`horon volume export|import` backs up memory together with the rest of the user's data ([hosting.md](hosting.md)).

## Pluggable memory backends

Besides the default `wiki` store, Horon supports omp-compatible pluggable memory backends selected by `[memory] backend` in `config.toml`, `HORON_AGENT_MEMORY_BACKEND` / `OMP_MEMORY_BACKEND`, `horon config set memory.backend <kind>`, or `/memory backend [global] <kind>` inside a session.

| Backend | Storage and behavior | Agent tools |
| --- | --- | --- |
| `wiki` (default when `[features] memory = true`) | Markdown pages + SQLite FTS5 index under `<home>/memory/wiki/` | `memory` |
| `off` | Disables memory prompt injection, extraction, and tools | none |
| `sharpshooter` | Rolling project notes (`architecture.md`, `product.md`, `style.md`, 120-line cap) under `<home>/agent/memories/sharpshooter/<bank>/` with evidence-verified prompt extraction queue and periodic consolidation | none (prompt-injected) |
| `local` | Two-phase SQLite pipeline producing `MEMORY.md`, `memory_summary.md`, `skills/<name>/SKILL.md`, and `learned.md` under `<home>/memories/` | `learn` (when `[autolearn] enabled = true`) |
| `mnemopi` | Local SQLite BEAM store (`working`, `episodic`, `fact` tiers) under `<home>/agent/memories/mnemopi/` with hybrid/polyphonic recall, sleep consolidation, and optional embeddings | `retain`, `recall`, `reflect`, `memory_edit`, `learn` |
| `hindsight` | Remote Hindsight HTTP bank client with durable local outbox (`0700`/`0600`, quarantine on 400/413/422 or 7-day expiry) and seeded/custom `<mental_models>` | `retain`, `recall`, `reflect`, `learn` |

ACP and RPC protocol sessions default memory to `off` unless `[memory] protocol_enabled = true` or `HORON_AGENT_MEMORY_BACKEND` / `OMP_MEMORY_BACKEND` is set. Subagents inherit their parent session's memory bank and tools without triggering background extraction or consolidation.

### `read memory://` by backend

- `wiki`: reads one wiki page (`memory://<id>`) or lists pages (`memory://`).
- `mnemopi`: returns the full entry with YAML frontmatter for `memory://<id>`.
- `local`: reads files under the local memory root via `memory://root/<path>` (path traversal outside the root is refused).
- `hindsight`: refuses `memory://<id>` with `HINDSIGHT_UNADDRESSABLE` guidance pointing to `recall` and `reflect`.

### `/memory` slash commands

| Command | Action |
| --- | --- |
| `/memory` or `/memory view` | Show the memory payload currently injected into the session |
| `/memory status` / `on` / `off` / `toggle` | Inspect or toggle session memory |
| `/memory backend [global] <kind>` | Switch session backend (`global` also saves `[memory] backend` to `config.toml`) |
| `/memory stats` | Show backend counts, tier stats, or outbox status |
| `/memory diagnose` | Check backend storage, configuration, and reachability |
| `/memory queue` | Show pending Sharpshooter extraction queue or Hindsight outbox items |
| `/memory sync` / `enqueue` / `rebuild` | Consolidate/flush pending work, enqueue the current transcript, or rebuild Local memory |
| `/memory clear` / `reset` | Clear backend state (Hindsight flushes the local outbox while preserving the remote bank) |
| `/memory mm list\|show\|refresh\|history\|seed\|delete\|reload` | Manage Hindsight mental models (interactive sessions only) |
