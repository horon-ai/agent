# Messages between agents (`irc`)

`irc` lets agents exchange short messages in-process without touching disk or network. It is on by default (`[tools] irc = false` or `HORON_AGENT_IRC=0` removes it). Inside a daemon, it connects subagent children, swarm members, and consented external sessions; in standalone `horon run`, a scoped family bus connects a parent and its live `task` children (unrelated standalone sessions still get `IRC is unavailable`).

## Actions

| Action | Arguments | Use |
| --- | --- | --- |
| `list` | — | Internal peers and live external sessions (with consent state), handles, and `unread` count |
| `send` | `to` (session id, unique handle/label, `parent`, or `all`), `message`, optional `reply_to`, `progress`, `nonce` | Send a message (`nonce` deduplicates retries from the same sender) |
| `wait` | optional `from`, `timeout_secs` (1–`wait_max_secs`, default 30), `direct_only` | Wait for a reply or a first message from a live task family member or owned worker |
| `inbox` | optional `from` | Read waiting messages without blocking |

## Scopes and visibility

| Scope | Relationship | Permission |
| --- | --- | --- |
| Subagents (`task`) | Parent and its live `task` children, and sibling `task` children (daemon or standalone) | Immediate, no prompt (`to: "parent"`, child handle, or session id). Bundled `scout`, `reviewer`, and `security-reviewer` include `irc`. |
| Swarm (`swarm`, `/effort swarm*`, `/subagent`) | Parent and children, siblings in one swarm, or sessions sharing `HORON_AGENT_SWARM_ID` | Immediate, no prompt (`to: "parent"`, unique label/handle, or session id) |
| External sessions | Independent sessions or another swarm in the same daemon | Consent-gated by `[irc] external_policy` (`ask` default, `allow`, `deny`, `confirm`). Refused in hosted `shared-worker` mode. |
| Broadcast (`to: "all"`) | Root session only | Reaches live `swarm` and `task` descendants of the sender; never crosses into external sessions |

For a live conversation, launch `task` with `blocking` omitted in a persistent session with `wait` available. Keep the returned `handle` and `session_id`. If the call blocks, the parent can only answer after it returns, so children should report to the parent without waiting for a reply. Siblings can still exchange messages while both run.

A child can call `irc` with `action: "list", include_external: false` to find peers. Use `to: "parent"` or the listed sibling handle. For `wait` and `inbox`, `from` accepts a session ID, a live task handle or `parent` from a child. A receiver can wait first. A blocked parent and a sibling queued for a full set of execution slots cannot answer yet. Send them updates without waiting for an immediate reply. Reply with `reply_to` set to the incoming message ID. If the envelope already arrived, process it directly.

An ambiguous handle is refused; use the session id. An unknown name says to run `irc action=list`.

### External session consent and `/irc`

Under the default `external_policy = "ask"`, the first message from an external session prompts the target session's user (`once` + 1 reply, `session`, `workspace`, `all`, or `deny` + block) and fails closed on timeout (`consent_timeout_secs`, default 60) or auto-resolved answers. Subagent and swarm children inherit their root session's external consent and cannot grant or bypass it. Manage grants at any time with `/irc status`, `/irc peers`, `/irc allow <session|workspace|all>`, `/irc deny <session>`, `/irc revoke <session|workspace|all>`, or `/irc policy <ask|allow|deny|confirm>`.

## Delivery and safeguards

| Receiver state | Delivery |
| --- | --- |
| Waiting in `wait` (or `wait` tool watching a `task` job) | Handed over immediately |
| In a turn | Injected at the next turn boundary (urgent from parent); late arrivals auto-drain into a follow-up turn |
| Idle | Woken into a new turn (external wakes are capped by `external_wake_budget`) |

Each mailbox holds `mailbox_cap` messages (default 100, dropping oldest); bodies are capped at `max_body_bytes` (default 64 KiB). Messages from one sender keep their `seq` order and deduplicate repeated `nonce`/ids. Runaway loops are bounded by per-pair rate limits (`peer_rate_limit = 30` per `peer_rate_window_secs = 60`), `external_wake_budget = 20` per `external_wake_window_secs = 600`, and `max_auto_turns = 8` consecutive automatic IRC turns (reset when the user sends a turn). External envelopes carry `origin="external"` (and `workspace` when known) and surface `[IRC external ← ...]` system notices in the client UI.

## Replies

A direct message (not a broadcast) creates a reply obligation: answer it with `send` and `reply_to`. A `progress: true` message reports progress without settling the obligation. When a question cannot be answered, reply saying so rather than staying silent.
