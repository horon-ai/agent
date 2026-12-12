//! Behavioral tests for pluggable omp memory backend config parsing and resolution.

use crate::memory_backends::{
    AutoLearnConfig, HindsightBudget, HindsightConfig, HindsightRetainMode, HindsightScoping, LocalMemoriesConfig,
    MemoryBackendKind, MemoryBackendSelectionConfig, MnemopiConfig, MnemopiEmbeddingVariant, MnemopiLlmMode,
    MnemopiScoping, RecallRelevanceMode, SharpshooterConfig, resolve_memory_backend_kind,
};

#[test]
fn backend_resolution_precedence_and_protocol_defaults() {
    let unset = MemoryBackendSelectionConfig::default();
    let local_off = LocalMemoriesConfig::default();

    // Interactive default preserves Horon wiki when features.memory = true.
    assert_eq!(
        resolve_memory_backend_kind(&unset, &local_off, true, false, false, true, None),
        MemoryBackendKind::Wiki
    );
    // Disabling features.memory turns unset backend off.
    assert_eq!(
        resolve_memory_backend_kind(&unset, &local_off, false, false, false, true, None),
        MemoryBackendKind::Off
    );
    // Prior `[memories] enabled = true` resolves to `local` when `[memory] backend` is unset.
    let prior_local = LocalMemoriesConfig {
        enabled: Some(true),
        ..Default::default()
    };
    assert_eq!(
        resolve_memory_backend_kind(&unset, &prior_local, true, false, false, true, None),
        MemoryBackendKind::Local
    );
    // RPC / ACP protocol mode defaults to Off even when config file picks mnemopi,
    // unless `protocol_enabled = true` or explicit env backend is set.
    let mnemopi_sel = MemoryBackendSelectionConfig {
        backend: Some(MemoryBackendKind::Mnemopi),
        protocol_enabled: false,
    };
    assert_eq!(
        resolve_memory_backend_kind(&mnemopi_sel, &local_off, true, true, false, true, None),
        MemoryBackendKind::Off
    );
    assert_eq!(
        resolve_memory_backend_kind(&mnemopi_sel, &local_off, true, true, true, true, None),
        MemoryBackendKind::Mnemopi
    );
    let opted_in = MemoryBackendSelectionConfig {
        backend: Some(MemoryBackendKind::Hindsight),
        protocol_enabled: true,
    };
    assert_eq!(
        resolve_memory_backend_kind(&opted_in, &local_off, true, true, false, true, None),
        MemoryBackendKind::Hindsight
    );
    // Session override and session_memory_enabled=false take highest priority.
    assert_eq!(
        resolve_memory_backend_kind(
            &opted_in,
            &local_off,
            true,
            false,
            false,
            true,
            Some(MemoryBackendKind::Sharpshooter)
        ),
        MemoryBackendKind::Sharpshooter
    );
    assert_eq!(
        resolve_memory_backend_kind(
            &opted_in,
            &local_off,
            true,
            false,
            false,
            false,
            Some(MemoryBackendKind::Sharpshooter)
        ),
        MemoryBackendKind::Off
    );
}

#[test]
fn camel_case_and_snake_case_config_aliases_parse_identically() {
    let ss: SharpshooterConfig = serde_json::from_str(
        r#"{
            "model": "smol",
            "minPromptLength": 1,
            "intervalMinutes": 0,
            "injectionTokenLimit": 9000
        }"#,
    )
    .expect("sharpshooter camelCase parses");
    assert_eq!(ss.model.as_deref(), Some("smol"));
    assert_eq!(ss.effective_min_prompt_length(), 2, "min prompt length clamps to 2");
    assert_eq!(ss.effective_interval_minutes(), 1, "interval minutes clamps to 1");
    assert_eq!(ss.injection_token_limit, 9000);

    let mn: MnemopiConfig = serde_json::from_str(
        r#"{
            "dbPath": "/tmp/custom.db",
            "scoping": "per-project-tagged",
            "autoRecall": false,
            "recallRelevance": "auto",
            "polyphonicRecall": true,
            "enhancedRecall": true,
            "proactiveLinking": true,
            "retainEveryNTurns": 6,
            "noEmbeddings": true,
            "embeddingVariant": "multilingual",
            "llmMode": "remote"
        }"#,
    )
    .expect("mnemopi camelCase parses");
    assert_eq!(mn.db_path.as_deref(), Some("/tmp/custom.db"));
    assert_eq!(mn.scoping, MnemopiScoping::PerProjectTagged);
    assert!(mn.scoping.allows_global_scope());
    assert!(!mn.auto_recall);
    assert_eq!(mn.recall_relevance, RecallRelevanceMode::Auto);
    assert!(mn.polyphonic_recall && mn.enhanced_recall && mn.proactive_linking);
    assert_eq!(mn.retain_every_n_turns, 6);
    assert!(mn.no_embeddings);
    assert_eq!(mn.embedding_variant, MnemopiEmbeddingVariant::Multilingual);
    assert_eq!(mn.llm_mode, MnemopiLlmMode::Remote);

    let hs: HindsightConfig = serde_json::from_str(
        r#"{
            "apiUrl": "http://127.0.0.1:9999",
            "bankId": "mybank",
            "bankIdPrefix": "dev",
            "scoping": "per-project-tagged",
            "globalScope": true,
            "retainMode": "last-turn",
            "recallBudget": "high",
            "mentalModelMaxTokens": 99999,
            "projectIds": { "agent-0123456789ab": "team-agent" }
        }"#,
    )
    .expect("hindsight camelCase parses");
    assert_eq!(hs.api_url, "http://127.0.0.1:9999");
    assert_eq!(hs.scoping, HindsightScoping::PerProjectTagged);
    assert!(hs.allows_global_scope());
    assert_eq!(hs.retain_mode, HindsightRetainMode::LastTurn);
    assert_eq!(hs.recall_budget, HindsightBudget::High);
    assert_eq!(hs.effective_mental_model_max_tokens(), 8192);
    assert_eq!(
        hs.project_ids.get("agent-0123456789ab").map(String::as_str),
        Some("team-agent")
    );
    assert!(AutoLearnConfig::default().enabled);
}

#[test]
fn backend_agent_tools_matrix_matches_omp_contract() {
    assert!(MemoryBackendKind::Off.agent_tools(true).is_empty());
    assert!(MemoryBackendKind::Sharpshooter.agent_tools(true).is_empty());
    assert!(MemoryBackendKind::Wiki.agent_tools(true).is_empty());
    assert!(MemoryBackendKind::Local.agent_tools(true).is_empty());
    assert!(MemoryBackendKind::Local.agent_tools(false).is_empty());
    assert_eq!(
        MemoryBackendKind::Mnemopi.agent_tools(true),
        &["recall", "retain", "reflect", "memory_edit", "learn"]
    );
    assert_eq!(
        MemoryBackendKind::Mnemopi.agent_tools(false),
        &["recall", "retain", "reflect", "memory_edit"]
    );
    assert_eq!(
        MemoryBackendKind::Hindsight.agent_tools(true),
        &["recall", "retain", "reflect", "learn"]
    );
    assert_eq!(
        MemoryBackendKind::Hindsight.agent_tools(false),
        &["recall", "retain", "reflect"]
    );
}
