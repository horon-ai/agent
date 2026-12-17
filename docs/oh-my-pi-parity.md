# Context, caching and independent child tasks

Use `task` when the model can delegate a self-contained assignment. It does not require a swarm, a task graph or a slash command. The model chooses when to call it. The existing `/subagent` command and swarm policy are separate.

## Running child tasks

A native tool call can start several children. For example:

```json
{"intent":"Check two independent paths","context":"Report filenames and findings.","tasks":[{"name":"Parser","agent":"scout","task":"Locate the parser."},{"name":"Checks","task":"Find the lint command.","tools":["read","ls"]}]}
```

- Omit `agent` for the `default` role. Use `plan`, `worker`, `tiny`, `reviewer`, `memory`, `scout`, `security-reviewer` or a named agent definition for a specialist. An unknown role runs as `default` and its row says `requested_agent`; an invalid assignment or an unreadable definition rejects the batch before it starts. Model and effort follow [the subagent order](swarm.md#subagent-model-and-effort).
- A child has a separate conversation and compaction state. It shares the working directory, not a private filesystem. Avoid overlapping writes. Its tools are the intersection of the parent's grants, the child-safe built-ins (including `irc`), the role and the optional `tools` list. It cannot run another `task`, use `swarm` or gain privileges through a dispatcher. Approval restrictions still apply; a child has no independent interactive approval client.
- Live `task` children can exchange mid-run questions and updates with their parent (`to: "parent"`) and siblings via `irc` ([irc.md](irc.md)), both under a daemon and in standalone `horon run`. Calling `wait` on a running `task` job automatically wakes on child IRC messages.
- A persistent session with `wait` returns a job ID and a child session ID for each assignment. Completion wakes the parent or queues the result on its active turn. Use `wait` with `action: "wait"` and `task_id` when blocked, `action: "cancel"` to stop, or `action: "output"` for the saved answer. The parent can also read `agent://<session_id>`. A failed assignment does not discard successful siblings.
- Set `blocking: true` for answers in input order. One-shot, memory-only and no-`wait` sessions do this automatically. Memory-only calls do not publish saved child results. The normal `core` profile offers `task` immediately. Remove it with `[tools] disabled = ["task"]`.
- `[agents] task_max_concurrency` defaults to 32 running children per registry. Queue time does not count toward `task_max_runtime_secs` (default 0). Zero removes the corresponding limit. The terminal panel tracks up to 32 queued or running children and shows up to three rows. Each row disappears when its child finishes, fails or is cancelled. Switching sessions clears the panel.

## Implementation map

Reference: [oh-my-pi 19.5.1, revision 8c7359e](https://github.com/can1357/oh-my-pi/tree/8c7359ebedac4d61b25cc904851ee2ae491acf98), [MIT license](https://github.com/can1357/oh-my-pi/blob/8c7359ebedac4d61b25cc904851ee2ae491acf98/LICENSE) (Mario Zechner, Can Bölük, Stencil Labs, Inc.). The agent, AI and coding-agent packages also carry MIT. Horon implements the decisions in Rust; it does not vendor the TypeScript source. Reference paths start at `packages/`, Horon paths at `crates/`.

| Decision | oh-my-pi | Horon implementation and change from b81269807 |
|---|---|---|
| Trigger | `agent/src/compaction/compaction.ts`, `resolveThresholdTokens`, `shouldCompact` | `compaction-core/src/lib.rs`, `resolve_threshold_tokens` and `base/src/compaction/mod.rs`, `should_compact_with`. Instead of window tiers, trigger strictly above the window less max(15%, 16,384), capped at 690,000. Impossible default reserves fall back to the proportional value. A positive `threshold_tokens` wins over `threshold_percent`; a fixed limit at or above the window uses the prompt budget. |
| Usage | `agent/src/compaction/transcript-tokens.ts`, `estimateTranscriptTokens`; `compactionContextTokens` | `base/src/compaction/mod.rs`, `effective_token_count_with`. Add only positive growth since the last request to observed usage; never undercut the stored estimate. Count cache reads and writes according to the wire, including a zero fresh-input report. |
| Cut and recovery | `findCutPoint`, `prepareCompaction` | `base/src/compaction/budget.rs`, `recent_token_allowance`; `compaction-core/src/lib.rs`, `recent_cutoff_for_token_budget`. Walk backward in whole tool groups. The 20,000-token tail fits the 80% recovery band minus the reserve floor, or half the band if the floor fills it. Scale down for measured undercounts. Preserve the latest real user request even after tool results or reminders. |
| Summary | `agent/src/compaction/prompts/compaction-summary.md`, `compaction-update-summary.md` and `compaction-turn-prefix.md` | `base/src/compaction/summary.rs`, `build_structured_prompt` and `generate_structured_summary`. Preserve pending questions, merge prior progress and explain a split turn. Bound input to 80% of the summarizer window less output. Default output is 80% of the reserve, capped at 16,384; `summary_max_tokens` overrides it. `provider-openai/src/chat/mod.rs`, `build_body`, applies a per-request limit on all four wires. Invalid output is never committed as a valid summary. |
| Cache identity | `ai/src/providers/openai-shared.ts`, `getOpenAIPromptCacheKey`, `markOpenAIPromptCacheBoundaries` | `provider-openai/src/chat/prompt_cache.rs`, `apply_prompt_cache` and `mark_boundaries`. Use the lineage or session ID, not a hash of changing system text and tools. Preserve the host policy and explicit overrides. For official GPT-5.6+ calls, mark the leading instruction run, user inputs and tool-result runs. A stable key alone never guarantees a hit. |
| Cache markers | `ai/src/providers/anthropic.ts`, `applyHeadCaching` and `applyPromptCaching` | `provider-openai/src/wire/anthropic.rs`, `apply_cache_breakpoints`. Count existing marks toward four. Anchor stable instructions and non-deferred tools, then the latest message, every fifteenth conversational user turn, the stable suffix boundary and the previous message while space remains. Skip reasoning. `send` removes the optional one-hour lifetime then the markers on cache-specific HTTP 400 errors, remembering rejection across forks. |
| Child lifetime and grants | `coding-agent/src/task/index.ts`, `TaskTool.execute`; `task/parallel.ts` and `task/executor.ts` | `app-core/src/tool/task.rs`, `Assignment::prepare` and `TaskTool::execute`; `task/worker.rs`, `Child::run_queued`. A direct tool replaces an alias with no runnable target. Preflight all roles, acquire a shared slot, fork the provider and isolate the registry. |
| Return and cancellation | `coding-agent/src/async/job-manager.ts` and `session/async-job-delivery.ts` | `base/src/background/lifecycle.rs`, `spawn_with_notify_for_tool_call`; `app-core/src/tool/task/worker.rs`, `Child::run` and `Drop`. Reuse job ownership, cancellation and the parent result store. Dropping an in-flight tool wait also aborts its tool. |
| Terminal | `coding-agent/src/ui/dock/subagents.tsx`, `previewCall` and `subagentEntries` | `Child::observe`, `harness-api-server/src/background_progress.rs` and `tui/src/subagent.rs`, `Subagents::observe`. Reuse session-scoped progress events. Update one row per child instead of appending a line per event. |

## Local comparison

Baseline `b81269807` and candidate `213e656a9`, same local macOS arm64 machine and Cargo dev profile. Both ran against a loopback Chat Completions fixture with no credentials and isolated homes. Only the model replies were scripted. These are diagnostic observations, not production or CI performance claims.

| Workload | Baseline | Candidate |
|---|---:|---:|
| Local cache, input units reused on repeat | 28,032 / 28,092 (99.79%) | 28,032 / 28,092 (99.79%) |
| First and repeated long request, wall time | 407.139 ms / 430.832 ms | 394.266 ms / 418.161 ms |
| First reactive summary, turn | 4 | 7 |
| Reactive summary, pre to post | 5,819 to 999 | 9,765 to 1,312 |
| Emergency compaction, pre to post | 8,019 to 1,360 | 8,019 to 1,360 |

- Retry: seed the same session with two 54,000-character English turns, then repeat a short request. The fixture reuses complete 128-unit prefix blocks keyed by the received `prompt_cache_key` over system, tools and ordered conversation. One local unit is four UTF-8 bytes. It is not a provider token. Both keys stayed stable. The local hit ratio did not improve. **Actual provider cache-read tokens divided by provider input tokens were not measured**: no production service or account was used. A single pair of process times includes startup and session restore and does not establish a speedup.
- Reactive: cap context at 11,200, set reserve to 512 and recent tokens to 1,024, and submit 3,400-character turns with three local reads per turn and the same structured model answer. Compare the first applied `reactive` event on each side, not equal-sized histories. The candidate sent an output limit of 1,344. The emergency case used an 8,000-token cap and six 6,800-character turns. Counts are the agent's event estimates, not billing data.
- A 120 by 40 terminal running the binaries showed `Subagents  1 running`, `Scout · tool: read` and `Scout · done: read`. Both automatic delivery and explicit wait reached the parent. A separate cancellation produced no successful child answer. The provider saw `task`, `wait` and `read` on the parent, only `read` on the scout.

## Differences and risks

- Horon uses its script-aware estimate rather than the upstream native tokenizer. Usage deltas are anchored to the local request estimate, not provider token offsets. The session store requires a real user instruction and complete tool groups to survive. A large protected suffix can exceed the target. The 95% emergency guard, manual and native strategies and validated JSON summaries remain Horon contracts. A split turn is described inside one structured summary rather than by a separate model call. The upstream remote streaming compactor, model-specific threshold catalog and optional shake strategies are not ported.
- Horon uses its own four provider wires, host checks and profile settings, not the upstream provider catalog. Long cache IDs use a SHA-256 prefix instead of Bun's hash. Children inherit the parent cache root rather than a provider-specific sibling lane. The same key can still miss when the prompt changes or the server evicts it. Set `prompt_cache_key = false` on a gateway that rejects the field.
- Independent tasks use one child depth and the built-in job manager. Horon does not replicate upstream worker threads, speculative launches, nested delegation or a worktree-per-child mode. Custom SDK callbacks and external tool servers are not forwarded. Job output is bounded by existing retention. The panel shows live work. Use the job or child ID to read a saved result, including after reconnecting.
