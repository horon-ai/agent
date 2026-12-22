use super::Config;
use horon_agent_config_types::{MemoryBackendKind, resolve_memory_backend_kind};

// Kept strictly sorted in ASCII lexicographical order for `binary_search` in `config_env_fingerprint`.
pub(super) const CONFIG_ENV_KEYS: &[&str] = &[
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_PROJECT_ID",
    "HINDSIGHT_API_TOKEN",
    "HINDSIGHT_API_URL",
    "HINDSIGHT_AUTO_RECALL",
    "HINDSIGHT_AUTO_RETAIN",
    "HINDSIGHT_BANK_ID",
    "HINDSIGHT_BANK_ID_PREFIX",
    "HINDSIGHT_BANK_MISSION",
    "HINDSIGHT_DEBUG",
    "HINDSIGHT_GLOBAL_SCOPE",
    "HINDSIGHT_MENTAL_MODELS_ENABLED",
    "HINDSIGHT_MENTAL_MODEL_AUTO_SEED",
    "HINDSIGHT_RECALL_BUDGET",
    "HINDSIGHT_RECALL_CONTEXT_TURNS",
    "HINDSIGHT_RECALL_MAX_QUERY_CHARS",
    "HINDSIGHT_RECALL_MAX_TOKENS",
    "HINDSIGHT_RETAIN_CONTEXT",
    "HINDSIGHT_RETAIN_EVERY_N_TURNS",
    "HINDSIGHT_RETAIN_MISSION",
    "HINDSIGHT_RETAIN_MODE",
    "HINDSIGHT_SCOPING",
    "HOME",
    "HORON_AGENT_ACP_PROFILE",
    "HORON_AGENT_ACP_PROTOCOL_V2",
    "HORON_AGENT_ACP_TOOL_PROFILE",
    "HORON_AGENT_AMBIENT_ENABLED",
    "HORON_AGENT_AMBIENT_MAX_INTERVAL",
    "HORON_AGENT_AMBIENT_MIN_INTERVAL",
    "HORON_AGENT_AMBIENT_MODEL",
    "HORON_AGENT_AMBIENT_PROACTIVE",
    "HORON_AGENT_AMBIENT_PROVIDER",
    "HORON_AGENT_ANTHROPIC_REASONING_EFFORT",
    "HORON_AGENT_AUTOJUDGE_ATTEMPT_TIMEOUT_MS",
    "HORON_AGENT_AUTOJUDGE_ENABLED",
    "HORON_AGENT_AUTOJUDGE_MODEL",
    "HORON_AGENT_AUTOLEARN_ENABLED",
    "HORON_AGENT_AUTOREVIEW_ENABLED",
    "HORON_AGENT_AUTOREVIEW_MODEL",
    "HORON_AGENT_AUTO_POKE",
    "HORON_AGENT_BING_API_KEY",
    "HORON_AGENT_BING_API_KEY_ENV",
    "HORON_AGENT_BING_MARKET",
    "HORON_AGENT_CHECK_UPDATES",
    "HORON_AGENT_CODEMODE",
    "HORON_AGENT_COMPACTION_SUMMARY_MODEL",
    "HORON_AGENT_CROSS_PROVIDER_FAILOVER",
    "HORON_AGENT_DEBUG_SOCKET",
    "HORON_AGENT_DEFAULT_REASONING_DISPLAY",
    "HORON_AGENT_DIFF_LINE_WRAP",
    "HORON_AGENT_DISABLED_TOOLS",
    "HORON_AGENT_DISABLE_BASE_TOOLS",
    "HORON_AGENT_EDIT_MODE",
    "HORON_AGENT_GATEWAY_BIND_ADDR",
    "HORON_AGENT_GATEWAY_ENABLED",
    "HORON_AGENT_GATEWAY_PORT",
    "HORON_AGENT_GEMINI_FORCE_OAUTH",
    "HORON_AGENT_HOOK_POST_TOOL",
    "HORON_AGENT_HOOK_POST_TOOL_FEEDBACK",
    "HORON_AGENT_HOOK_POST_TOOL_FEEDBACK_TIMEOUT_MS",
    "HORON_AGENT_HOOK_PRE_REQUEST",
    "HORON_AGENT_HOOK_PRE_REQUEST_TIMEOUT_MS",
    "HORON_AGENT_HOOK_PRE_TOOL",
    "HORON_AGENT_HOOK_PRE_TOOL_TIMEOUT_MS",
    "HORON_AGENT_HOOK_PRE_TOOL_TRANSFORM",
    "HORON_AGENT_HOOK_PRE_TOOL_TRANSFORM_TIMEOUT_MS",
    "HORON_AGENT_HOOK_SESSION_END",
    "HORON_AGENT_HOOK_SESSION_START",
    "HORON_AGENT_HOOK_TURN_END",
    "HORON_AGENT_HOOK_TURN_START",
    "HORON_AGENT_IDLE_HIBERNATION_SECS",
    "HORON_AGENT_IRC",
    "HORON_AGENT_KV_CACHE_MISS_NOTICES",
    "HORON_AGENT_LANGUAGE",
    "HORON_AGENT_MAX_RETRIES",
    "HORON_AGENT_MCP_TOOLS",
    "HORON_AGENT_MCP_TOOLS_TOKEN_THRESHOLD",
    "HORON_AGENT_MEMORY_BACKEND",
    "HORON_AGENT_MEMORY_EMBEDDING_BACKEND",
    "HORON_AGENT_MEMORY_EMBEDDING_BASE_URL",
    "HORON_AGENT_MEMORY_EMBEDDING_DIM",
    "HORON_AGENT_MEMORY_EMBEDDING_MODEL",
    "HORON_AGENT_MEMORY_ENABLED",
    "HORON_AGENT_MEMORY_JEV_PROVIDER",
    "HORON_AGENT_MEMORY_MODEL",
    "HORON_AGENT_MODEL_PRESET",
    "HORON_AGENT_MEMORY_PROTOCOL_ENABLED",
    "HORON_AGENT_MEMORY_SIDECAR_ENABLED",
    "HORON_AGENT_MESSAGE_TIMESTAMPS",
    "HORON_AGENT_MODEL",
    "HORON_AGENT_NESTED_AGENTS_MD",
    "HORON_AGENT_NO_EMOJI",
    "HORON_AGENT_NTFY_SERVER",
    "HORON_AGENT_NTFY_TOPIC",
    "HORON_AGENT_OPENAI_NATIVE_COMPACTION_MODE",
    "HORON_AGENT_OPENAI_NATIVE_COMPACTION_THRESHOLD_TOKENS",
    "HORON_AGENT_OPENAI_REASONING_EFFORT",
    "HORON_AGENT_OPENAI_SERVICE_TIER",
    "HORON_AGENT_OPENAI_TRANSPORT",
    "HORON_AGENT_PERSIST_MEMORY_INJECTIONS",
    "HORON_AGENT_PERSONA",
    "HORON_AGENT_PRESERVE_REASONING_CONTEXT",
    "HORON_AGENT_PREVENT_SLEEP_WHILE_STREAMING",
    "HORON_AGENT_PROVIDER",
    "HORON_AGENT_READ_DEDUP",
    "HORON_AGENT_REASONING_DISPLAY",
    "HORON_AGENT_RETRY_BACKOFF_CAP_SECS",
    "HORON_AGENT_SAME_PROVIDER_ACCOUNT_FAILOVER",
    "HORON_AGENT_SANDBOX",
    "HORON_AGENT_SEARXNG_URL",
    "HORON_AGENT_SHOW_THINKING",
    "HORON_AGENT_STORAGE_SYNC",
    "HORON_AGENT_STREAM_IDLE_TIMEOUT_SECS",
    "HORON_AGENT_SWARM_DEEP_ROOT_EFFORT",
    "HORON_AGENT_SWARM_DELEGATION",
    "HORON_AGENT_SWARM_EFFORT",
    "HORON_AGENT_SWARM_ENABLED",
    "HORON_AGENT_SWARM_MAX_CONCURRENT_AGENTS",
    "HORON_AGENT_SWARM_MODEL",
    "HORON_AGENT_SWARM_ROOT_EFFORT",
    "HORON_AGENT_SWARM_SPAWN_MODE",
    "HORON_AGENT_SWARM_STALL_AFTER_SECS",
    "HORON_AGENT_SWARM_STALL_NUDGE",
    "HORON_AGENT_TIMEZONE",
    "HORON_AGENT_TOOLS",
    "HORON_AGENT_TOOL_PROFILE",
    "HORON_AGENT_TOOL_RESULT_AGING",
    "HORON_AGENT_TRUSTED_EXTERNAL_AUTH_SOURCES",
    "HORON_AGENT_UPDATE_CHANNEL",
    "HORON_AGENT_WAKE_MODE",
    "HORON_AGENT_WEBSEARCH_ENGINE",
    "HORON_AGENT_WEBSEARCH_FALLBACK_ENGINES",
    "HORON_HOME",
    "MNEMOPI_AUTO_RECALL",
    "MNEMOPI_AUTO_RETAIN",
    "MNEMOPI_BANK",
    "MNEMOPI_DB_PATH",
    "MNEMOPI_DEBUG",
    "MNEMOPI_EMBEDDING_API_KEY",
    "MNEMOPI_EMBEDDING_API_URL",
    "MNEMOPI_EMBEDDING_INPUT_TYPE",
    "MNEMOPI_EMBEDDING_MODEL",
    "MNEMOPI_EMBEDDING_QUERY_PREFIX",
    "MNEMOPI_EMBEDDING_VARIANT",
    "MNEMOPI_ENHANCED_RECALL",
    "MNEMOPI_INJECTION_TOKEN_LIMIT",
    "MNEMOPI_LLM_API_KEY",
    "MNEMOPI_LLM_BASE_URL",
    "MNEMOPI_LLM_MODE",
    "MNEMOPI_LLM_MODEL",
    "MNEMOPI_NO_EMBEDDINGS",
    "MNEMOPI_POLYPHONIC_RECALL",
    "MNEMOPI_PROACTIVE_LINKING",
    "MNEMOPI_RECALL_CONTEXT_TURNS",
    "MNEMOPI_RECALL_LIMIT",
    "MNEMOPI_RECALL_MAX_QUERY_CHARS",
    "MNEMOPI_RECALL_RELEVANCE",
    "MNEMOPI_RETAIN_EVERY_N_TURNS",
    "MNEMOPI_SCOPING",
    "OMP_MEMORY_BACKEND",
    "XDG_CONFIG_HOME",
];

/// Whether one of the documented variables selects a memory backend for this process.
///
/// An environment selection outranks every file layer, including a trusted project file, so
/// the project resolver has to ask the same question the config resolver does.
pub(crate) fn memory_backend_env_selected() -> bool {
    ["HORON_AGENT_MEMORY_BACKEND", "OMP_MEMORY_BACKEND"]
        .into_iter()
        .find_map(|key| match std::env::var(key) {
            Ok(value) => MemoryBackendKind::parse(&value),
            Err(_) => None,
        })
        .is_some()
}

/// Whether this Horon home already holds memory written by an earlier release.
///
/// One scan per config generation: the answer only changes when the home or the
/// config is reloaded, and it is read from `effective_memory_backend` on the
/// turn path.
fn existing_wiki_memory_present() -> bool {
    static SCANS: std::sync::LazyLock<std::sync::Mutex<(u64, std::collections::HashMap<std::path::PathBuf, bool>)>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new((u64::MAX, std::collections::HashMap::new())));
    let Ok(home) = crate::storage::horon_agent_dir() else {
        return false;
    };
    let generation = super::config_reload_generation();
    let mut scans = SCANS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if scans.0 != generation {
        scans.0 = generation;
        scans.1.clear();
    }
    if let Some(present) = scans.1.get(&home) {
        return *present;
    }
    let present = wiki_store_present(&home);
    scans.1.insert(home, present);
    present
}

fn wiki_store_present(home: &std::path::Path) -> bool {
    let root = home.join("memory");
    if !root.is_dir() {
        return false;
    }
    // Derived and migration records prove the store was used even if its page
    // files were removed by hand afterwards.
    for name in ["index.sqlite", "migration.json", "global.json"] {
        if root.join(name).is_file() {
            return true;
        }
    }
    ["wiki", "projects", "notes", "test"]
        .into_iter()
        .any(|name| dir_holds_memory_files(&root.join(name)))
}

fn dir_holds_memory_files(root: &std::path::Path) -> bool {
    let mut pending = vec![root.to_path_buf()];
    let mut examined = 0usize;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            examined += 1;
            if examined > 8192 {
                return false;
            }
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if matches!(path.extension().and_then(|ext| ext.to_str()), Some("md" | "json")) {
                return true;
            }
        }
    }
    false
}

impl Config {
    /// Resolve the active memory backend for a session.
    pub fn effective_memory_backend(
        &self,
        is_protocol_mode: bool,
        session_memory_enabled: bool,
        session_override: Option<MemoryBackendKind>,
    ) -> MemoryBackendKind {
        let explicit_env = memory_backend_env_selected();
        let resolved = resolve_memory_backend_kind(
            &self.memory,
            &self.memories,
            self.features.memory,
            is_protocol_mode,
            explicit_env,
            session_memory_enabled,
            session_override,
        );
        // A fresh install defaults to `off`, matching omp. An existing home that
        // already holds wiki memory (pages, the pre-wiki JSON store, or the
        // store's own record) keeps `wiki`, so an update never silently switches
        // an operator's memory off. An explicit `[memory] backend`, an explicit
        // environment backend and a session override always win over this
        // default.
        if resolved == MemoryBackendKind::Wiki
            && self.memory.backend.is_none()
            && session_override.is_none()
            && !explicit_env
            && !existing_wiki_memory_present()
        {
            return MemoryBackendKind::Off;
        }
        resolved
    }

    /// Persist `[memory] backend = "<kind>"` in `config.toml`, preserving other sections.
    pub fn set_memory_backend(kind: Option<MemoryBackendKind>) -> anyhow::Result<()> {
        crate::memory_settings::save_backend(kind)
    }
}
