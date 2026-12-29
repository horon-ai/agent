# horon agent philosophy

Language: **English** | [한국어](PHILOSOPHY.ko.md)

This document says what horon agent is for, which principles the code already follows, which ideas it took from omp2, and which it left out. It states a direction and a test for new work. It does not change any requirement: `AGENTS.md` is the contract and wins when the two disagree. Every claim names the file, issue, or run where it can be checked; a sentence without one is a decision, not a measurement.

## What horon is

One agent with two equal modes. In headless mode a program drives a session: a one-shot command (`run`), the daemon (`serve`) with a harness API on a local socket for SDKs (`api-bridge`), ACP on stdio for editors (`acp`), and stdio JSONL RPC for host programs (`rpc`). In TUI mode a person drives one from the terminal through `horon-tui`. Both modes run the same agent loop (model calls, tools, sessions, MCP) on the same daemon, session store and configuration; the mode only says who is on the other end, and neither is a reduced form of the other. The modes ship as two binaries from one release tag: `horon-agent`, the agent binary every installation needs, and `horon-tui`, the TUI binary, a separate optional archive that drives the daemon through `horon-agent-sdk`. Server code can use the same engine through the Rust, TypeScript, and Python SDKs (`crates/agent-sdk`, `packages/sdk/typescript`, `packages/sdk/python`).

## Principles the code already follows

| # | Principle | What it means in practice | Where to check it |
|---|---|---|---|
| 1 | Beat jcode in every cell, never regress | jcode is the closest competitor; horon aims to be faster and smaller on every OS and every cell of the comparison benchmark. The floor is never slower than the recorded baseline. A tie inside the min–max overlap is not a win | `AGENTS.md` (Fixed requirement 3, Performance target), `packages/docs-site/reference/performance/benchmark.mdx`, `packages/docs-site/reference/performance/results.mdx` |
| 2 | Measure in CI, only there | Performance is measured by the `compare` suite in GitHub Actions; the same job builds the `dev` baseline and the candidate. Every reported number carries its window and sample count | `AGENTS.md` (Performance target), `.github/workflows/benchmark.yml` |
| 3 | Durability is not traded for speed | Originals (event log, blob, local state, runtime journal) are flushed; derived caches are rebuilt. A cell jcode keeps for that reason is reported as a structural difference, not hidden | `AGENTS.md` (Performance target, `[storage] sync`), `packages/docs-site/reference/protocol/session-store.mdx` |
| 4 | ACP v1 and v2 both | `initialize` answers with the highest version both sides support; adding v2 never breaks v1 | `AGENTS.md` (Fixed requirement 2), `packages/docs-site/reference/protocol/acp.mdx` |
| 5 | Two modes, one engine | Headless mode and TUI mode drive the same daemon and sessions. The agent binary has no terminal stack in its dependency graph; TUI mode is a separate package on the SDK, released from the same tag | `AGENTS.md` (Modes, binaries and release units; Fixed requirement 1), `scripts/ci/check_headless_graph.py`, `packages/docs-site/reference/release/install.mdx` |
| 6 | SDK-first | The harness API is the contract between the engine and any client, including the TUI and server code | `packages/docs-site/reference/protocol/harness-api.mdx`, `crates/agent-sdk` |
| 7 | Tools cost tokens | The `core` profile reaches every built-in tool but sends only the frequently used ones every request and reaches the rest through `toolbox`; schema bytes are a budget, not free | `AGENTS.md` (What this build is), `packages/docs-site/reference/runtime/tools.mdx` |
| 8 | One model path | `[providers.<name>] type` picks Chat Completions, OpenAI Responses, Anthropic Messages, or Gemini generateContent. One provider runtime posts directly to the endpoint. MCP and user-installed packages (`packages/docs-site/reference/runtime/packages.mdx`) provide external tools, with packages running in separate processes outside the model path | `AGENTS.md` (What this build is) |
| 9 | Clean cutover | Surface that stopped earning its place is deleted with every caller migrated, not kept behind an alias. The home directory moved to `~/.horon` with no compatibility path | commits `738712a2` (#7), `d6a0f81b` (#9), `a3a70db7` (#88) |
| 10 | Zero CI warnings | A run with warnings is not finished; the cause is fixed, not silenced | `AGENTS.md` (CI warnings), `scripts/ci/run_warnings.py` |

Clean cutover applies to internal leftovers only. ACP v1, harness API v1, and reading sessions stored by v0.1.x are promises to users and stay through v0.1.x (issue #153).

## Test for new work

A proposal fits when the answer to all five is yes. Section "Design principles" in `AGENTS.md` carries the short form.

1. It reduces per-request tokens or per-turn CPU, fsync, or memory, or it makes a measurement more honest.
2. CI `compare` or the structural gate can measure it.
3. It does not grow the `horon-agent` dependency graph or the binary.
4. It does not break ACP v1/v2, the SDKs, or stored sessions.
5. It does not bring back removed surface under another name.

The user-installed package implementation uses one exception to item 3's
dependency-graph rule: the internal data-contract crate `extension-types`
(`crates/extension-types`, package `horon-agent-extension-types`) draws only
from existing workspace dependencies, while `horon-agent-extension-sdk` and
`horon-package-example` stay outside the `horon-agent` binary graph. Keep the
no-package performance and binary size baselines, enforce the zero-overhead
`packages` bounds in the structural performance gate alongside a binary-size
check when extending the surface, and preserve ACP v1/v2, SDK and stored-session
compatibility, and the TUI dependency boundary.

## Adopted from omp2

omp2 is a much larger product (about 1.17 million lines of Rust and 1,361 locked packages when the adoption plan was written; that plan was a working file outside this repository, so both counts are approximate). Each item below was weighed against the test above. Every issue in the table is closed, and each row says what the code does now.

| Idea | What horon does | Issue |
|---|---|---|
| Tool schema tax | The mock server records body bytes, `tools` bytes, and tool count per request, and the structural gate holds a ceiling on `core`'s `tools` bytes (`prefix_tools_bytes_max` in `scripts/perf/structural_budget.json`) | #147 |
| Typed verdict | Every tool result carries a verdict (ok, partial, truncated, withheld, rejected, failed, interrupted) beside its text; the model still sees text. It reaches the store, the harness API, ACP, and the three SDKs, and each step was additive (`crates/tool-types/src/verdict.rs`) | #150 |
| Lenient argument repair with a record | A repaired call keeps its original arguments and the change list, counted per tool and emitted as an SDK event, with no new flush (`crates/session-types/src/repair_record.rs`) | #151 |
| Degradation receipts | A reduced tool schema or a dropped request parameter writes one receipt (kind, target) and emits an SDK event; no degradation means identical bytes (`crates/harness-api-server/src/degradation_receipts.rs`) | #152 |
| Honest ledger | Losing cells stay in the results with a reason (`packages/docs-site/reference/performance/results.mdx`); compatibility decisions and the ratchets that guard them are written down (`packages/docs-site/reference/architecture/crates.mdx`, "Growth ratchets") | #148, #153 |
| Typed errors at the boundary | The public Rust SDK returns an error enum, with `thiserror` as a direct dependency of `horon-agent-sdk` (`crates/agent-sdk/src/errors.rs`) | #156 |
| Measured tool placement | `core` sends twelve eager tools (including `todo`) plus `toolbox` (and `eval` when Python is on `PATH`), while `session_search` and `swarm` stay part of `core` (`CORE_TOOLS` in `crates/base/src/config/tool_surface.rs`) and sit in the listed tier behind `toolbox`. An SDK-driven session keeps `session_search` and `swarm` off unless its `enabled` list names them | #154, #155 |
| Written-down principles | This document and a short section in `AGENTS.md` | #149 |

## Left out, and why

| Idea | Reason |
|---|---|
| Per-tool `family@rev` versions and `lift()` | No planned tool-schema change needs it, and #150 keeps the model-facing bytes of existing calls unchanged |
| Forced tool-call steps | An extra request per turn works against principle 1 |
| Streaming dry-run of arguments | Adds CPU per turn and `compare` cannot show a gain |
| A `report_issue` tool | One more tool slot is paid on every request, and nothing on the receiving side reads the report; repair records (#151) cover the same need |
| KDL model catalog | A parser and about 123 data files in omp2 would grow install size; model names stay in config |
| In-process shell, `dyn` device bus, embedded Python extensions | These load in the agent process. User-installed packages run in separate child processes (principle 8) |
| Wholesale `anyhow` or `SmallVec` replacement | About 2,000 call sites for no measured gain; memory work targets allocations the profile names |
| Clean cutover of external contracts | Released versions exist; ACP v1, harness API v1, and stored sessions are kept |

## Changing this document

Edit `PHILOSOPHY.md` and `PHILOSOPHY.ko.md` in the same commit with the same headings, tables, and links (`python3 scripts/ci/check_docs_pairs.py` checks it). Neither file is compiled into the binary; only `docs/` is embedded (`crates/app-core/build.rs`; root `README.md` is not embedded), so this document adds no install size.
