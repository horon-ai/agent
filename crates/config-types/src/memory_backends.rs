//! Configuration contracts for pluggable memory backends (`off`, `sharpshooter`,
//! `mnemopi`, `local`, `hindsight`, plus Horon's built-in `wiki` compatibility mode).
//!
//! Every field accepts both Horon's `snake_case` TOML spelling and omp's
//! `camelCase` spelling via `#[serde(alias = "...")]`, so operator files written
//! from `omp.sh/docs/memory` pass `Config::check_strict()` without edits.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Selectable memory backend identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryBackendKind {
    Off,
    Sharpshooter,
    Mnemopi,
    Local,
    Hindsight,
    Wiki,
}

impl MemoryBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Sharpshooter => "sharpshooter",
            Self::Mnemopi => "mnemopi",
            Self::Local => "local",
            Self::Hindsight => "hindsight",
            Self::Wiki => "wiki",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "sharpshooter" => Some(Self::Sharpshooter),
            "mnemopi" => Some(Self::Mnemopi),
            "local" => Some(Self::Local),
            "hindsight" => Some(Self::Hindsight),
            "wiki" => Some(Self::Wiki),
            _ => None,
        }
    }

    /// Whether this backend is one of the omp pluggable backends (non-Wiki, non-Off).
    pub fn is_pluggable(self) -> bool {
        matches!(self, Self::Sharpshooter | Self::Mnemopi | Self::Local | Self::Hindsight)
    }

    /// Agent tool names exposed when this backend is active.
    ///
    /// Keeps `CORE_TOOLS` and `CORE_DISCOVERABLE_TOOLS` untouched when `Wiki` or `Off`
    /// is selected, and dynamically exposes only the active backend's tools.
    pub fn agent_tools(self, autolearn_enabled: bool) -> &'static [&'static str] {
        match self {
            Self::Off | Self::Sharpshooter | Self::Local | Self::Wiki => &[],
            Self::Mnemopi => {
                if autolearn_enabled {
                    &["recall", "retain", "reflect", "memory_edit", "learn"]
                } else {
                    &["recall", "retain", "reflect", "memory_edit"]
                }
            }
            Self::Hindsight => {
                if autolearn_enabled {
                    &["recall", "retain", "reflect", "learn"]
                } else {
                    &["recall", "retain", "reflect"]
                }
            }
        }
    }
}

impl std::fmt::Display for MemoryBackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `[memory]` table selecting the active memory backend.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryBackendSelectionConfig {
    /// Active backend (`off`, `sharpshooter`, `mnemopi`, `local`, `hindsight`, `wiki`).
    /// Unset keeps Horon's built-in `wiki` in interactive/daemon mode when `[features] memory = true`,
    /// or `off` in RPC/ACP protocol mode unless explicitly opted in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<MemoryBackendKind>,
    /// Allow configured memory backends in RPC and ACP protocol modes.
    /// Defaults to `false` (matching omp: memory is disabled by default in RPC/ACP).
    #[serde(alias = "protocolEnabled")]
    pub protocol_enabled: bool,
}

/// `[sharpshooter]` configuration for friction-gated project decision files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharpshooterConfig {
    /// Optional model override (`"aux"`, `"smol"`, `"default"`, or `<model>`). Unset uses `ModelRole::Aux`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Minimum user prompt length in Unicode characters before extraction triggers (default: 16, min: 2).
    #[serde(alias = "minPromptLength")]
    pub min_prompt_length: usize,
    /// Minimum consolidation cadence in minutes (default: 5, min: 1).
    #[serde(alias = "intervalMinutes")]
    pub interval_minutes: u64,
    /// Approximate token budget for injecting decision files into developer instructions (default: 15000).
    #[serde(alias = "injectionTokenLimit")]
    pub injection_token_limit: usize,
}

impl Default for SharpshooterConfig {
    fn default() -> Self {
        Self {
            model: None,
            min_prompt_length: 16,
            interval_minutes: 5,
            injection_token_limit: 15_000,
        }
    }
}

impl SharpshooterConfig {
    pub fn effective_min_prompt_length(&self) -> usize {
        self.min_prompt_length.max(2)
    }

    pub fn effective_interval_minutes(&self) -> u64 {
        self.interval_minutes.max(1)
    }
}

/// Bank scoping mode for `mnemopi`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MnemopiScoping {
    #[default]
    #[serde(alias = "per_project")]
    PerProject,
    #[serde(alias = "per_project_tagged")]
    PerProjectTagged,
    Global,
}

impl MnemopiScoping {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerProject => "per-project",
            Self::PerProjectTagged => "per-project-tagged",
            Self::Global => "global",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "per-project" | "per_project" => Some(Self::PerProject),
            "per-project-tagged" | "per_project_tagged" => Some(Self::PerProjectTagged),
            "global" => Some(Self::Global),
            _ => None,
        }
    }

    pub fn allows_global_scope(self) -> bool {
        matches!(self, Self::PerProjectTagged | Self::Global)
    }
}

/// Judge relevance filtering mode for `mnemopi` recall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecallRelevanceMode {
    #[default]
    Off,
    Auto,
    On,
}

impl RecallRelevanceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::On => "on",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "false" | "0" => Some(Self::Off),
            "auto" => Some(Self::Auto),
            "on" | "true" | "1" => Some(Self::On),
            _ => None,
        }
    }
}

/// Embedding language variant for `mnemopi`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MnemopiEmbeddingVariant {
    #[default]
    En,
    Multilingual,
}

impl MnemopiEmbeddingVariant {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Multilingual => "multilingual",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Self::En),
            "multilingual" | "multi" => Some(Self::Multilingual),
            _ => None,
        }
    }
}

/// LLM extraction mode for `mnemopi` sleep consolidation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MnemopiLlmMode {
    #[default]
    #[serde(alias = "aux")]
    Smol,
    Remote,
    None,
}

impl MnemopiLlmMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smol => "smol",
            Self::Remote => "remote",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "smol" | "aux" => Some(Self::Smol),
            "remote" => Some(Self::Remote),
            "none" | "off" => Some(Self::None),
            _ => None,
        }
    }
}

/// `[mnemopi]` configuration for local SQLite BEAM searchable memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MnemopiConfig {
    #[serde(alias = "dbPath", skip_serializing_if = "Option::is_none")]
    pub db_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bank: Option<String>,
    pub scoping: MnemopiScoping,
    #[serde(alias = "autoRecall")]
    pub auto_recall: bool,
    #[serde(alias = "recallRelevance")]
    pub recall_relevance: RecallRelevanceMode,
    #[serde(alias = "autoRetain")]
    pub auto_retain: bool,
    #[serde(alias = "polyphonicRecall")]
    pub polyphonic_recall: bool,
    #[serde(alias = "enhancedRecall")]
    pub enhanced_recall: bool,
    #[serde(alias = "proactiveLinking")]
    pub proactive_linking: bool,
    #[serde(alias = "retainEveryNTurns")]
    pub retain_every_n_turns: usize,
    #[serde(alias = "recallLimit")]
    pub recall_limit: usize,
    #[serde(alias = "recallContextTurns")]
    pub recall_context_turns: usize,
    #[serde(alias = "recallMaxQueryChars")]
    pub recall_max_query_chars: usize,
    #[serde(alias = "injectionTokenLimit")]
    pub injection_token_limit: usize,
    pub debug: bool,
    #[serde(alias = "noEmbeddings")]
    pub no_embeddings: bool,
    #[serde(alias = "embeddingVariant")]
    pub embedding_variant: MnemopiEmbeddingVariant,
    #[serde(alias = "embeddingModel", skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
    #[serde(alias = "embeddingApiUrl", skip_serializing_if = "Option::is_none")]
    pub embedding_api_url: Option<String>,
    #[serde(alias = "embeddingApiKey", skip_serializing_if = "Option::is_none")]
    pub embedding_api_key: Option<String>,
    #[serde(alias = "embeddingQueryPrefix", skip_serializing_if = "Option::is_none")]
    pub embedding_query_prefix: Option<String>,
    #[serde(alias = "embeddingInputType", skip_serializing_if = "Option::is_none")]
    pub embedding_input_type: Option<String>,
    #[serde(alias = "llmMode")]
    pub llm_mode: MnemopiLlmMode,
    #[serde(alias = "llmBaseUrl", skip_serializing_if = "Option::is_none")]
    pub llm_base_url: Option<String>,
    #[serde(alias = "llmApiKey", skip_serializing_if = "Option::is_none")]
    pub llm_api_key: Option<String>,
    #[serde(alias = "llmModel", skip_serializing_if = "Option::is_none")]
    pub llm_model: Option<String>,
}

impl Default for MnemopiConfig {
    fn default() -> Self {
        Self {
            db_path: None,
            bank: None,
            scoping: MnemopiScoping::PerProject,
            auto_recall: true,
            recall_relevance: RecallRelevanceMode::Off,
            auto_retain: true,
            polyphonic_recall: false,
            enhanced_recall: false,
            proactive_linking: false,
            retain_every_n_turns: 4,
            recall_limit: 8,
            recall_context_turns: 3,
            recall_max_query_chars: 4000,
            injection_token_limit: 5000,
            debug: false,
            no_embeddings: false,
            embedding_variant: MnemopiEmbeddingVariant::En,
            embedding_model: None,
            embedding_api_url: None,
            embedding_api_key: None,
            embedding_query_prefix: None,
            embedding_input_type: None,
            llm_mode: MnemopiLlmMode::Smol,
            llm_base_url: None,
            llm_api_key: None,
            llm_model: None,
        }
    }
}

/// `[memories]` configuration for the `local` background session-summary backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalMemoriesConfig {
    /// Earlier opt-in flag (`[memories] enabled = true` resolves to `memory.backend = "local"` when unset).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Optional model override (`"aux"`, `"smol"`, `"default"`, or `<model>`).
    /// Unset uses `ModelRole::Default` for Phase 1 and `ModelRole::Aux` for Phase 2.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(alias = "maxRolloutAgeDays")]
    pub max_rollout_age_days: u64,
    #[serde(alias = "minRolloutIdleHours")]
    pub min_rollout_idle_hours: u64,
    #[serde(alias = "maxRolloutsPerStartup")]
    pub max_rollouts_per_startup: usize,
    #[serde(alias = "threadScanLimit")]
    pub thread_scan_limit: usize,
    #[serde(alias = "maxRawMemoriesForGlobal")]
    pub max_raw_memories_for_global: usize,
    #[serde(alias = "stage1Concurrency")]
    pub stage1_concurrency: usize,
    #[serde(alias = "stage1LeaseSeconds")]
    pub stage1_lease_seconds: u64,
    #[serde(alias = "stage1RetryDelaySeconds")]
    pub stage1_retry_delay_seconds: u64,
    #[serde(alias = "phase2LeaseSeconds")]
    pub phase2_lease_seconds: u64,
    #[serde(alias = "phase2RetryDelaySeconds")]
    pub phase2_retry_delay_seconds: u64,
    #[serde(alias = "phase2HeartbeatSeconds")]
    pub phase2_heartbeat_seconds: u64,
    #[serde(alias = "rolloutPayloadPercent")]
    pub rollout_payload_percent: f64,
    #[serde(alias = "phase1InputTokenLimit")]
    pub phase1_input_token_limit: usize,
    #[serde(alias = "fallbackTokenLimit")]
    pub fallback_token_limit: usize,
    #[serde(alias = "summaryInjectionTokenLimit")]
    pub summary_injection_token_limit: usize,
}

impl Default for LocalMemoriesConfig {
    fn default() -> Self {
        Self {
            enabled: None,
            model: None,
            max_rollout_age_days: 30,
            min_rollout_idle_hours: 12,
            max_rollouts_per_startup: 64,
            thread_scan_limit: 300,
            max_raw_memories_for_global: 200,
            stage1_concurrency: 8,
            stage1_lease_seconds: 120,
            stage1_retry_delay_seconds: 120,
            phase2_lease_seconds: 180,
            phase2_retry_delay_seconds: 180,
            phase2_heartbeat_seconds: 30,
            rollout_payload_percent: 0.7,
            phase1_input_token_limit: 4000,
            fallback_token_limit: 16_000,
            summary_injection_token_limit: 5000,
        }
    }
}

/// Scoping mode for the `hindsight` remote memory backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HindsightScoping {
    #[default]
    #[serde(alias = "per_project_tagged")]
    PerProjectTagged,
    #[serde(alias = "per_project")]
    PerProject,
    Global,
}

impl HindsightScoping {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerProjectTagged => "per-project-tagged",
            Self::PerProject => "per-project",
            Self::Global => "global",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "per-project-tagged" | "per_project_tagged" => Some(Self::PerProjectTagged),
            "per-project" | "per_project" => Some(Self::PerProject),
            "global" => Some(Self::Global),
            _ => None,
        }
    }
}

/// Transcript retain mode for `hindsight`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HindsightRetainMode {
    #[default]
    #[serde(alias = "full_session")]
    FullSession,
    #[serde(alias = "last_turn")]
    LastTurn,
}

impl HindsightRetainMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FullSession => "full-session",
            Self::LastTurn => "last-turn",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full-session" | "full_session" => Some(Self::FullSession),
            "last-turn" | "last_turn" => Some(Self::LastTurn),
            _ => None,
        }
    }
}

/// Recall/reflect effort budget for `hindsight`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HindsightBudget {
    Low,
    #[default]
    Mid,
    High,
}

impl HindsightBudget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Mid => "mid",
            Self::High => "high",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "mid" | "medium" => Some(Self::Mid),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

/// `[hindsight]` configuration for the remote Hindsight server backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HindsightConfig {
    #[serde(alias = "apiUrl")]
    pub api_url: String,
    #[serde(alias = "apiToken", skip_serializing_if = "Option::is_none")]
    pub api_token: Option<String>,
    #[serde(alias = "bankId", skip_serializing_if = "Option::is_none")]
    pub bank_id: Option<String>,
    #[serde(alias = "bankIdPrefix", skip_serializing_if = "Option::is_none")]
    pub bank_id_prefix: Option<String>,
    /// Explicit project identifier keyed by the project's resolved default key
    /// (shown by `/memory stats`). An entry replaces the default tag/bank suffix
    /// for that one project, which is how a team shares one bank across devices
    /// or reconnects memories written under an older folder-name scope.
    #[serde(default, alias = "projectIds", skip_serializing_if = "BTreeMap::is_empty")]
    pub project_ids: BTreeMap<String, String>,
    pub scoping: HindsightScoping,
    #[serde(alias = "globalScope")]
    pub global_scope: bool,
    #[serde(alias = "bankMission", skip_serializing_if = "Option::is_none")]
    pub bank_mission: Option<String>,
    #[serde(alias = "retainMission", skip_serializing_if = "Option::is_none")]
    pub retain_mission: Option<String>,
    #[serde(alias = "autoRecall")]
    pub auto_recall: bool,
    #[serde(alias = "autoRetain")]
    pub auto_retain: bool,
    #[serde(alias = "retainMode")]
    pub retain_mode: HindsightRetainMode,
    #[serde(alias = "retainEveryNTurns")]
    pub retain_every_n_turns: usize,
    #[serde(alias = "retainOverlapTurns")]
    pub retain_overlap_turns: usize,
    #[serde(alias = "retainContext")]
    pub retain_context: String,
    #[serde(alias = "conversationTags")]
    pub conversation_tags: Vec<String>,
    #[serde(alias = "recallBudget")]
    pub recall_budget: HindsightBudget,
    #[serde(alias = "recallMaxTokens")]
    pub recall_max_tokens: usize,
    #[serde(alias = "recallContextTurns")]
    pub recall_context_turns: usize,
    #[serde(alias = "recallMaxQueryChars")]
    pub recall_max_query_chars: usize,
    #[serde(alias = "recallTypes")]
    pub recall_types: Vec<String>,
    pub debug: bool,
    #[serde(alias = "requestTimeoutMs")]
    pub request_timeout_ms: u64,
    #[serde(alias = "reflectTimeoutMs")]
    pub reflect_timeout_ms: u64,
    #[serde(alias = "recallTimeoutMs")]
    pub recall_timeout_ms: u64,
    #[serde(alias = "retainTimeoutMs")]
    pub retain_timeout_ms: u64,
    #[serde(alias = "mentalModelsEnabled")]
    pub mental_models_enabled: bool,
    #[serde(alias = "mentalModelAutoSeed")]
    pub mental_model_auto_seed: bool,
    #[serde(alias = "mentalModelMaxTokens")]
    pub mental_model_max_tokens: usize,
    #[serde(alias = "mentalModelMaxRenderChars")]
    pub mental_model_max_render_chars: usize,
}

impl Default for HindsightConfig {
    fn default() -> Self {
        Self {
            api_url: "http://localhost:8888".to_string(),
            api_token: None,
            bank_id: None,
            bank_id_prefix: None,
            project_ids: BTreeMap::new(),
            scoping: HindsightScoping::PerProjectTagged,
            global_scope: false,
            bank_mission: None,
            retain_mission: None,
            auto_recall: true,
            auto_retain: true,
            retain_mode: HindsightRetainMode::FullSession,
            retain_every_n_turns: 3,
            retain_overlap_turns: 2,
            retain_context: "omp".to_string(),
            conversation_tags: Vec::new(),
            recall_budget: HindsightBudget::Mid,
            recall_max_tokens: 1024,
            recall_context_turns: 1,
            recall_max_query_chars: 800,
            recall_types: vec!["world".to_string(), "experience".to_string()],
            debug: false,
            request_timeout_ms: 30_000,
            reflect_timeout_ms: 120_000,
            recall_timeout_ms: 30_000,
            retain_timeout_ms: 60_000,
            mental_models_enabled: true,
            mental_model_auto_seed: true,
            mental_model_max_tokens: 2048,
            mental_model_max_render_chars: 16_000,
        }
    }
}

impl HindsightConfig {
    pub fn effective_mental_model_max_tokens(&self) -> usize {
        self.mental_model_max_tokens.clamp(256, 8192)
    }

    pub fn allows_global_scope(&self) -> bool {
        matches!(self.scoping, HindsightScoping::PerProjectTagged) && self.global_scope
    }
}

/// `[autolearn]` toggle controlling whether the `learn` tool is exposed on supporting backends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoLearnConfig {
    pub enabled: bool,
}

impl Default for AutoLearnConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Resolve the active memory backend according to omp precedence plus Horon Wiki compatibility.
pub fn resolve_memory_backend_kind(
    selection: &MemoryBackendSelectionConfig,
    memories: &LocalMemoriesConfig,
    features_memory: bool,
    is_protocol_mode: bool,
    explicit_env_backend: bool,
    session_memory_enabled: bool,
    session_override: Option<MemoryBackendKind>,
) -> MemoryBackendKind {
    if !session_memory_enabled {
        return MemoryBackendKind::Off;
    }
    if let Some(override_kind) = session_override {
        return override_kind;
    }
    if is_protocol_mode && !selection.protocol_enabled && !explicit_env_backend {
        return MemoryBackendKind::Off;
    }
    if let Some(kind) = selection.backend {
        return kind;
    }
    if memories.enabled == Some(true) {
        return MemoryBackendKind::Local;
    }
    if !features_memory {
        return MemoryBackendKind::Off;
    }
    MemoryBackendKind::Wiki
}
