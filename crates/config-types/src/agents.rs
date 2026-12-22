//! `[agents]`: model defaults and limits for subagents, swarm workers and memory.

use crate::{SwarmDelegationMode, SwarmSpawnMode};
use serde::{Deserialize, Serialize};

/// Agent-specific model defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentsConfig {
    pub task_max_concurrency: usize,
    pub task_max_runtime_secs: u64,
    /// Default model for every `task` subagent whose `[subagents.<name>]`
    /// table and definition name none. A session `/subagent_model` choice wins
    /// over it. Unset or `inherit` runs the child on the parent's model.
    pub task_model: Option<String>,
    /// Default reasoning effort for every `task` subagent whose
    /// `[subagents.<name>]` table and definition name none. Unset or `inherit`
    /// keeps the parent's effort.
    pub task_effort: Option<String>,
    /// The `[model_presets.<name>]` new top-level sessions start with. Unset
    /// starts without one. Env override: `HORON_AGENT_MODEL_PRESET`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_preset: Option<String>,
    /// Optional default model override for spawned swarm/subagent sessions.
    ///
    /// Leave unset (or use `"inherit"` / `"coordinator"`) to have spawned swarm
    /// agents inherit the spawning coordinator's model. Set to a concrete model
    /// string to change the worker default. An explicit `model` in the swarm
    /// tool overrides this default for newly spawned workers.
    pub swarm_model: Option<String>,
    /// Optional default reasoning effort for spawned swarm/subagent sessions
    /// (`"low"`, `"medium"`, `"high"`, ...). Applied when a `swarm spawn`
    /// call does not pass an explicit `effort`. Leave unset to let workers
    /// inherit the provider-wide reasoning effort.
    pub swarm_effort: Option<String>,
    /// Maximum elapsed seconds for a spawned child, starting at its first turn. Zero disables it.
    pub swarm_child_runtime_secs: u32,
    /// Maximum main-model requests a live child may start. Zero disables it.
    pub swarm_child_request_limit: u32,
    /// Notify the child and attached clients before its last allowed model request.
    pub swarm_child_request_notice: bool,
    /// Maximum reasoning effort at spawn, using the standard effort ladder.
    pub swarm_max_spawn_effort: Option<String>,
    /// Root reasoning effort in light swarm mode. Unset or invalid means `max`.
    /// This does not change worker effort (`swarm_effort`).
    pub swarm_root_effort: Option<String>,
    /// Root reasoning effort in deep swarm mode. Unset or invalid means `max`.
    pub swarm_deep_root_effort: Option<String>,
    /// Default spawn mode for swarm-created agents. Every mode runs the worker
    /// in this process; the value only names how the coordinator reports it.
    pub swarm_spawn_mode: SwarmSpawnMode,
    /// How readily a top-level session delegates to `task` subagents on its own:
    /// `auto` (default) delegates two or more independent slices or a broad
    /// unfamiliar area, `eager` delegates every substantial change, `off`
    /// carries no delegation guidance.
    /// Env override: `HORON_AGENT_SWARM_DELEGATION`.
    pub swarm_delegation: SwarmDelegationMode,
    /// Jev Decisions provider for recall: auto, openrouter, typesafe, aimlapi,
    /// or horon-agent. Auto uses a provider-specific BYOK credential before HoronAgent.
    #[serde(default = "default_memory_jev_provider")]
    pub memory_jev_provider: String,
    /// Minimum Jev relevance probability. Invalid values fail closed.
    #[serde(default = "default_memory_jev_threshold")]
    pub memory_jev_threshold: f32,
    /// Optional model override for memory extraction only, never recall.
    pub memory_model: Option<String>,
    // Cross-session consolidation: new memories per pass (Horon default `20`) and the
    // injected summary byte cap (Horon default `4096`, where omp caps by tokens).
    pub memory_consolidation_min_new: usize,
    pub memory_consolidation_summary_bytes: usize,
    /// Whether optional automatic memory extraction may use a text-generating
    /// sidecar. Recall always uses Jev and is independent of this setting.
    #[serde(default = "default_memory_sidecar_enabled")]
    pub memory_sidecar_enabled: bool,
    /// Legacy setting, retained for config compatibility. Jev recall ignores it.
    #[serde(default = "default_memory_rerank_cadence")]
    pub memory_rerank_cadence: usize,
    /// Legacy setting, retained for config compatibility. Jev recall ignores it.
    #[serde(default = "default_memory_rerank_votes")]
    pub memory_rerank_votes: usize,
    /// Legacy setting, retained for config compatibility. Jev recall ignores it.
    #[serde(default = "default_memory_rerank_min_agree")]
    pub memory_rerank_min_agree: usize,
    /// Legacy benchmark/debug embedding backend. Jev recall never uses it.
    #[serde(default = "default_memory_embedding_backend")]
    pub memory_embedding_backend: String,
    /// OpenAI embedding model name when `memory_embedding_backend = "openai"`.
    /// Unset = `text-embedding-3-small`. Env: `HORON_AGENT_MEMORY_EMBEDDING_MODEL`.
    #[serde(default)]
    pub memory_embedding_model: Option<String>,
    /// Optional override for the embeddings API base URL (no trailing slash),
    /// for OpenAI-compatible gateways. Unset = `https://api.openai.com/v1`.
    /// Env: `HORON_AGENT_MEMORY_EMBEDDING_BASE_URL`.
    #[serde(default)]
    pub memory_embedding_base_url: Option<String>,
    /// Optional override for the remote embedding dimensionality (vector-space
    /// metadata / sanity checks). Unset = inferred from the model name.
    #[serde(default)]
    pub memory_embedding_dim: Option<usize>,
    /// Maximum number of live swarm worker agents in one swarm. This is the RAM
    /// safety budget for both recursive ad hoc spawning and deep-mode `run_plan`
    /// parallelism. Completed/stopped workers do not consume slots. Light mode
    /// still uses a smaller fixed fan-out. `0` disables this configurable guard,
    /// leaving only the absolute `MAX_SWARM_MEMBERS` hard cap.
    /// Env override: `HORON_AGENT_SWARM_MAX_CONCURRENT_AGENTS`.
    #[serde(default = "default_swarm_max_concurrent_agents")]
    pub swarm_max_concurrent_agents: usize,
    /// Stalled-worker watchdog window in seconds. A running swarm worker with
    /// no streamed tokens, tool events, or task heartbeats for this long, and
    /// no tool currently executing, is flagged as stalled in swarm status and
    /// its coordinator is notified once. `0` disables the watchdog.
    /// Env override: `HORON_AGENT_SWARM_STALL_AFTER_SECS`.
    #[serde(default = "default_swarm_stall_after_secs")]
    pub swarm_stall_after_secs: u64,
    /// When the watchdog flags a worker as stalled, also queue a short nudge
    /// message into the worker's own session. Off by default.
    /// Env override: `HORON_AGENT_SWARM_STALL_NUDGE`.
    #[serde(default)]
    pub swarm_stall_nudge: bool,
}

fn default_swarm_stall_after_secs() -> u64 {
    600
}

fn default_swarm_max_concurrent_agents() -> usize {
    32
}

fn default_memory_embedding_backend() -> String {
    "local".to_string()
}

fn default_memory_jev_provider() -> String {
    "auto".to_string()
}

fn default_memory_jev_threshold() -> f32 {
    0.8
}

fn default_memory_sidecar_enabled() -> bool {
    true
}

fn default_memory_rerank_cadence() -> usize {
    3
}

fn default_memory_rerank_votes() -> usize {
    2
}

fn default_memory_rerank_min_agree() -> usize {
    2
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            task_max_concurrency: 32,
            task_max_runtime_secs: 0,
            task_model: None,
            task_effort: None,
            model_preset: None,
            swarm_model: None,
            swarm_effort: None,
            swarm_child_runtime_secs: 0,
            swarm_child_request_limit: 0,
            swarm_child_request_notice: true,
            swarm_max_spawn_effort: None,
            swarm_root_effort: None,
            swarm_deep_root_effort: None,
            swarm_spawn_mode: SwarmSpawnMode::default(),
            swarm_delegation: SwarmDelegationMode::default(),
            memory_jev_provider: default_memory_jev_provider(),
            memory_jev_threshold: default_memory_jev_threshold(),
            memory_model: None,
            memory_consolidation_min_new: 20,
            memory_consolidation_summary_bytes: 4096,
            memory_sidecar_enabled: default_memory_sidecar_enabled(),
            memory_rerank_cadence: default_memory_rerank_cadence(),
            memory_rerank_votes: default_memory_rerank_votes(),
            memory_rerank_min_agree: default_memory_rerank_min_agree(),
            memory_embedding_backend: default_memory_embedding_backend(),
            memory_embedding_model: None,
            memory_embedding_base_url: None,
            memory_embedding_dim: None,
            swarm_max_concurrent_agents: default_swarm_max_concurrent_agents(),
            swarm_stall_after_secs: default_swarm_stall_after_secs(),
            swarm_stall_nudge: false,
        }
    }
}

impl AgentsConfig {
    /// Resolve a swarm mode's root effort without allowing orchestration
    /// sentinels to recurse into another mode. Unknown values preserve the
    /// historical maximum-effort behavior without invalidating other settings.
    pub fn root_effort_for_swarm(&self, deep: bool) -> &'static str {
        let configured = if deep {
            self.swarm_deep_root_effort.as_deref()
        } else {
            self.swarm_root_effort.as_deref()
        };
        let value = configured.unwrap_or("max").trim();
        ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .find(|level| level.eq_ignore_ascii_case(value))
            .unwrap_or("max")
    }
}
