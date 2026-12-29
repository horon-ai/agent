# Sessions

A session is the conversation, its todos, goal, artifacts and runtime journal. It is stored as an append-only event log at `<home>/sessions/<id>/events.jsonl` with large payloads stored by content hash. Compaction, rewind and archive add records; they never delete an original.

## Common tasks

| Need | How |
| --- | --- |
| Continue the latest session | `horon --continue` |
| Continue a specific one | `horon --resume <id>`, or `/resume [id]` in the terminal client |
| Pick a session | On a terminal, `horon --resume` opens `/resume` with only this directory's main sessions. Piped, it prints every session as `id`, title, folder, time |
| See the current session's details and its file | `/session` (names `<home>/sessions/<id>/events.jsonl`) |
| Start fresh in the same folder | `/new` |
| Branch from an earlier point into a new session | `/fork` |
| Rename | `/rename <title>` or `horon session rename` |
| Keep going after the folder was renamed or moved | `horon session move <id> <new folder> --apply` (clears saved `shell_dir`) |
| Hide from the list without deleting | `horon session archive`; bring back with `horon session restore` or `/archived` |
| Delete for good | `horon session delete <id> --yes`, or `/session delete` for the current one |
| A readable transcript | `horon export <id>` (Markdown) or `--html` (offline HTML); skips `<system-reminder>`, strips 7/8-bit ANSI before redaction and trailing swarm reminders, cuts tool results over 4 KiB, refuses FIFO `--out` |
| Move a session to another machine | `horon session export <id> --output <dir>` then `horon session import <dir>` (original events and blobs) |
| Check for damage | `horon session inspect <id> [--json]` (read-only), `horon session doctor` (`torn_tail_bytes`, `messages=<n>`, `migration_required=true`), `horon session recover-to <id> --output <dir>` |
| Bring in a Claude Code or Codex transcript | `horon session import-transcript <file> --apply`, then `horon --resume <id>` with the id it prints |

These commands take the session ID, its memorable short name (`fox`) or its whole title. A name that several sessions share is refused with their IDs.

Before writing an offline session bundle, import checks that every declared event page is readable, uses the supported protocol and belongs to the manifest's session, and verifies that the declared history reaches the expected heads. If source and destination histories diverge, import retains both full histories and reports a conflict after the last valid page. The session then waits for a choice: `horon session inspect <id>` shows how each branch ends, and `horon session select <id> <head>` continues one of them here (the first characters of the head are enough). The other branch stays stored and can be selected later. The write phase is not an all-or-nothing transaction; keep the source bundle until verification and do not modify it during import.

A repaired or rewound session keeps the branch it left. The bundle names the branch the exporting machine worked on, and a machine without work of its own in that session continues there. A bundle written by an older version does not name it; export the session again with this version.

A session whose stored records are damaged is left out of `horon --resume` and `horon --continue`, and named on stderr; attempting to resume a damaged session prints the `horon session recover-to <id> --output <new folder>` command. The others stay available.

The terminal client says so when it opens a session whose folder is gone. A session that is still open somewhere adopts metadata-only updates (`adopt_metadata_tail`) before turns, resumes, subscribe/attach, and aging, while unmerged non-metadata divergence fails closed with `SourceConflict`. Destructive or rewriting CLI operations (`delete`, `move`, `rename`, `migrate`, `move-to-worktree`) refuse a session held open elsewhere with `the session is open in horon-tui or another Horon process; leave it there and try again`.

`horon --continue` opens your own conversations and the forks of them. It leaves out a session that an agent started, such as a reviewer or a worker; open one with `horon --resume <id>`.

An imported transcript is text only; commands and other tool calls stay in it as text, with their results. It runs on your provider: the other agent's model is kept only when the active profile lists it, and `-m` or `/model` picks another.

## Deleting

| Case | Result |
| --- | --- |
| `horon session delete <id> --yes` | Transcript, todos, goal attachment, artifacts and runtime journal are removed. The memorable name or the whole title works too when only one session has it. An id with nothing stored prints `no stored session` and still exits `0` |
| A running daemon has the session open | Refused with `session is open` |
| A client just left it | The daemon keeps it open for a reconnect grace (about 30 s); `/session delete` retries in the background until it can delete |
| The session never stored a message | Nothing to remove; reported as deleted |

## What a resumed session contains

- The full stored history, including tool calls and results.
- Older parts that compaction summarized: the model sees the summary; the original stays readable through `read history://current`. When this happens on its own during a conversation, `horon-tui` says so in one line, with the size before and after. When there is no time for a summary, the oldest messages are left out instead, and the line says that.
- Undo history does not survive a restart ([editing.md](editing.md)).
- The session keeps its provider profile, model, and persisted per-session choices across restarts even when zero messages were saved (`plan-mode/`, `memory_off`/`memory_backend`, `trim_chars`, `shell_dir`, `service_tier`, `advisor`, effort, `autoreview`/`autojudge`, `--add-dir`, subagent models and preset, and monotonic `consult`); `/fork`, `/side`, and handoffs inherit those choices together with language, timezone, and persona (`Session::inherit_choices`). `/model` changes the provider profile and model.

## Moving a session to another machine

`horon cloud move --session <id> --host <ssh alias>` hands a session to another machine, with its whole transcript, its
todos and the project's git state (commits, uncommitted work and `.env` files). The project sits at the same path there.
From then on only that machine may run turns; here the session answers with where it went.

- `horon cloud doctor --host <alias>` checks the machine first. It needs `horon` and `git` there and an SSH login without a
  prompt. `move --dry-run` copies and verifies without handing over.
- `horon cloud attach` continues the session in this terminal, on its machine.
- `horon cloud return` brings it back and merges the code three-way with what you changed here meanwhile (git 2.38 or
  newer). Files both sides changed in the same place are named and left as they are here; the work of the other machine is at
  `refs/horon-agent-cloud/<id>/cloud`. `--refs-only` fetches that ref without merging. A return that was interrupted can be
  run again.
- `horon cloud where` lists the sessions that were moved.

## Unattended sessions

Sessions with no client attached (swarm workers, scheduled work) keep running in the daemon. When one stops for a decision:

| Situation | Command |
| --- | --- |
| An input with an unknown outcome | `horon runtime-state show --session <id>`, then `resolve-input ... --action retry\|cancel` |
| Waiting for a human approval | `horon approvals resolve --request-id <id> --verdict retry\|skip`, then `horon --resume <id> run "<message>"` when the run has exited. `horon run` prints the request id. Add `--tool-call-id <id>` when the command asks for it |

## Storage durability

`[storage] sync = "full"` (default) flushes originals so they survive power loss; `fast` survives a crash but not a power loss. Derived caches are rebuilt, not flushed. A turn sends its next model request while the disk confirms what was just said, and waits for it before a tool changes anything and before the turn is reported as done.
