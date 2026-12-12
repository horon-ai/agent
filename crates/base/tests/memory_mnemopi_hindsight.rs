//! Behavioral integration tests for `mnemopi` (SQLite BEAM + FTS5 + scoping +
//! preview clipping + `memory_edit` + embedding fallback) and `hindsight`
//! (loopback HTTP server + durable outbox + quarantine + mental models + LCS diff).

use horon_agent_base::config::{Config, MemoryBackendKind, MnemopiConfig, MnemopiLlmMode, MnemopiScoping};
use horon_agent_base::memory_backends::{
    MemoryEditRequest, ProjectIdentity, RetainItem, SessionMemoryContext, mnemopi, prepare_turn_memory,
    tool_memory_edit,
};
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev_home: Option<std::ffi::OsString>,
}

impl EnvHomeGuard {
    fn new() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("temp HORON_HOME");
        let prev_home = std::env::var_os("HORON_HOME");
        horon_agent_base::env::set_var("HORON_HOME", dir.path());
        Config::invalidate_cache();
        Self {
            _lock: lock,
            _dir: dir,
            prev_home,
        }
    }
}

impl Drop for EnvHomeGuard {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(prev) => horon_agent_base::env::set_var("HORON_HOME", prev),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

#[tokio::test]
async fn mnemopi_retries_unwritten_turns_without_importing_preselection_history() {
    use horon_agent_base::memory_backends::{
        on_turn_end, pending_session_flush, reset_session_memory, unregister_session_context,
    };
    let home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.mnemopi.no_embeddings = true;
    config.mnemopi.llm_mode = MnemopiLlmMode::None;
    config.mnemopi.retain_every_n_turns = 1;
    let ctx = SessionMemoryContext {
        session_id: "retention-retry".into(),
        parent_session_id: None,
        working_dir: Some(project.path().to_string_lossy().into_owned()),
        is_protocol_mode: false,
        memory_enabled: true,
        backend_override: Some(MemoryBackendKind::Mnemopi),
        ephemeral: false,
    };
    let entry = |position, role, text: &str| horon_agent_base::memory_backends::RetentionEntry {
        position,
        role,
        text: text.into(),
    };
    let mut entries = vec![entry(0, "user", "Before enabling memory: secret phrase cedar.")];
    reset_session_memory(&ctx, &config, 2);
    let storage = home._dir.path().join("memories");
    std::fs::write(&storage, b"not a directory").unwrap();
    // Compaction removed position 1, the final pre-selection message.
    entries.push(entry(2, "user", "Keep the amber release policy."));
    on_turn_end(&ctx, &config, &entries).await;
    std::fs::remove_file(storage).unwrap();
    entries.clear(); // The original active window was compacted after the failed write.
    entries.push(entry(3, "assistant", "Use a violet approval label."));
    on_turn_end(&ctx, &config, &entries).await;
    on_turn_end(&ctx, &config, &entries).await;
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi).unwrap();
    let hits = mnemopi::recall::recall(&banks, &config.mnemopi, "next-session", "amber", None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("amber release policy"));
    assert!(hits[0].content.contains("violet approval label"));
    assert!(!hits[0].content.contains("cedar"));
    let earlier = pending_session_flush(
        ctx.clone(),
        &config,
        vec![entry(4, "user", "Remember the garnet workflow.")],
    );
    let later = pending_session_flush(
        ctx.clone(),
        &config,
        vec![entry(5, "user", "Remember the emerald workflow.")],
    );
    // Poll the close first: it no longer sees the pre-compaction snapshot.
    tokio::join!(biased; later, earlier);
    for query in ["garnet", "emerald"] {
        let hits = mnemopi::recall::recall(&banks, &config.mnemopi, "next-session", query, None)
            .await
            .unwrap();
        assert!(hits.iter().any(|hit| hit.content.contains(query)));
    }
    unregister_session_context(&ctx.session_id);
}

#[tokio::test]
async fn mnemopi_scoping_recall_clipping_frontmatter_edit_and_embedding_fallback() {
    let _home = EnvHomeGuard::new();
    let proj_a = tempfile::tempdir().unwrap();
    let proj_b = tempfile::tempdir().unwrap();
    let id_a = ProjectIdentity::from_working_dir(Some(proj_a.path().to_str().unwrap()));
    let id_b = ProjectIdentity::from_working_dir(Some(proj_b.path().to_str().unwrap()));

    // 1. `per-project` isolates banks and rejects `scope = "global"`.
    let mut cfg = MnemopiConfig {
        scoping: MnemopiScoping::PerProject,
        no_embeddings: true,
        llm_mode: MnemopiLlmMode::None,
        polyphonic_recall: true,
        enhanced_recall: true,
        ..Default::default()
    };
    let banks_a = mnemopi::schema::ResolvedMnemopiBanks::resolve(&id_a, &cfg).unwrap();
    let banks_b = mnemopi::schema::ResolvedMnemopiBanks::resolve(&id_b, &cfg).unwrap();
    let global_refused = mnemopi::store::retain_items(
        &banks_a,
        &cfg,
        "sess-a",
        &[RetainItem {
            content: "shared note".to_string(),
            context: None,
            tags: vec![],
            scope: Some("global".to_string()),
            veracity: None,
        }],
        1,
    )
    .await
    .expect_err("per-project must reject global writes");
    assert!(global_refused.to_string().contains("Global scope"), "{global_refused}");

    // Store a >600-char memory in project A and verify 500-char preview clipping + full YAML frontmatter read.
    let long_body = format!(
        "Rust workspace caching policy: {} END_MARKER",
        "always pin Cargo.lock and check incremental build budgets. ".repeat(14)
    );
    let ids = mnemopi::store::retain_items(
        &banks_a,
        &cfg,
        "sess-a",
        &[RetainItem {
            content: long_body.clone(),
            context: Some("ci-rules".to_string()),
            tags: vec!["rust".to_string(), "ci".to_string()],
            scope: None,
            veracity: Some("stated".to_string()),
        }],
        1,
    )
    .await
    .unwrap();
    assert_eq!(ids.len(), 1);
    let mem_id = ids[0].clone();

    let hits_a = mnemopi::recall::recall(&banks_a, &cfg, "sess-a", "Cargo.lock caching policy", None)
        .await
        .unwrap();
    assert_eq!(hits_a.len(), 1);
    assert!(hits_a[0].clipped, "entries over 500 chars must clip in recall");
    assert!(hits_a[0].preview.contains(&format!("memory://{mem_id}")));
    assert!(!hits_a[0].preview.contains("END_MARKER"));

    // Project B cannot see Project A's memory under `per-project`.
    let hits_b = mnemopi::recall::recall(&banks_b, &cfg, "sess-b", "Cargo.lock caching policy", None)
        .await
        .unwrap();
    assert!(hits_b.is_empty());

    // `read memory://<id>` returns YAML frontmatter + full unclipped content.
    let full = mnemopi::store::read_memory_url(&banks_a, &mem_id).unwrap();
    assert!(full.starts_with("---\nid: "));
    assert!(full.contains("editable: true"));
    assert!(full.contains("END_MARKER"));

    // 2. `per-project-tagged` merges global + project banks on recall.
    cfg.scoping = MnemopiScoping::PerProjectTagged;
    let banks_a_tagged = mnemopi::schema::ResolvedMnemopiBanks::resolve(&id_a, &cfg).unwrap();
    let banks_b_tagged = mnemopi::schema::ResolvedMnemopiBanks::resolve(&id_b, &cfg).unwrap();
    mnemopi::store::retain_items(
        &banks_a_tagged,
        &cfg,
        "sess-a",
        &[RetainItem {
            content: "Global coding preference: always reply in concise Korean.".to_string(),
            context: None,
            tags: vec!["pref".to_string()],
            scope: Some("global".to_string()),
            veracity: Some("stated".to_string()),
        }],
        2,
    )
    .await
    .unwrap();
    let cross_hits = mnemopi::recall::recall(&banks_b_tagged, &cfg, "sess-b", "concise Korean", None)
        .await
        .unwrap();
    assert_eq!(cross_hits.len(), 1);
    assert!(cross_hits[0].content.contains("concise Korean"));

    // 3. `memory_edit`: update triggers `<memory-recall-changes>` on recalled ID, invalidate hides from recall,
    // and `fact` rows are editable in place.
    let mut app_cfg = Config::default();
    app_cfg.memory.backend = Some(MemoryBackendKind::Mnemopi);
    app_cfg.mnemopi = cfg.clone();
    let sess_ctx = SessionMemoryContext {
        session_id: "sess-edit".to_string(),
        parent_session_id: None,
        working_dir: Some(proj_a.path().to_string_lossy().to_string()),
        is_protocol_mode: false,
        memory_enabled: true,
        backend_override: None,
        ephemeral: false,
    };
    let (recalled_first, _) = prepare_turn_memory(&sess_ctx, &app_cfg, "Cargo.lock caching policy").await;
    assert!(
        recalled_first.is_some(),
        "first turn auto_recall should populate recalled_ids"
    );

    let edited = tool_memory_edit(
        &sess_ctx,
        &app_cfg,
        MemoryEditRequest {
            id: &mem_id,
            op: "update",
            content: Some("Updated Cargo.lock caching rule v2"),
            tags: None,
            veracity: None,
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(edited.status, "ok");
    assert!(edited.affected_recalled_snapshot);

    // Next turn delivers a one-shot `<memory-recall-changes>` reminder.
    let (_, reminder) = prepare_turn_memory(&sess_ctx, &app_cfg, "follow up question").await;
    assert!(
        reminder
            .as_deref()
            .is_some_and(|r| r.contains("<memory-recall-changes>") && r.contains(&mem_id)),
        "expected recall change reminder, got {reminder:?}"
    );
    let (_, second_reminder) = prepare_turn_memory(&sess_ctx, &app_cfg, "third question").await;
    assert!(second_reminder.is_none(), "change reminder must be one-shot");

    // Invalidate hides entry from recall.
    let inv = tool_memory_edit(
        &sess_ctx,
        &app_cfg,
        MemoryEditRequest {
            id: &mem_id,
            op: "invalidate",
            content: None,
            tags: None,
            veracity: None,
            reason: Some("superseded"),
        },
    )
    .await
    .unwrap();
    assert_eq!(inv.status, "ok");
    let after_inv = mnemopi::recall::recall(
        &banks_a_tagged,
        &cfg,
        "sess-edit",
        "Updated Cargo.lock caching rule v2",
        None,
    )
    .await
    .unwrap();
    assert!(after_inv.iter().all(|h| h.id != mem_id));

    // Insert a derived `fact` row and confirm `memory_edit` can forget it directly.
    {
        let conn = mnemopi::schema::open_beam_db(&banks_a_tagged.project_db_path).unwrap();
        conn.execute(
            "INSERT INTO facts (id, bank, subject, predicate, object, content, veracity, created_at) VALUES ('fact_readonly1', ?1, 'Horon', 'uses', 'SQLite', 'Horon uses SQLite', 'inferred', '2026-12-10T00:00:00Z')",
            rusqlite::params![banks_a_tagged.project_bank_name],
        )
        .unwrap();
    }
    let fact_edit = tool_memory_edit(
        &sess_ctx,
        &app_cfg,
        MemoryEditRequest {
            id: "fact_readonly1",
            op: "forget",
            content: None,
            tags: None,
            veracity: None,
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(fact_edit.status, "ok");
    assert!(
        mnemopi::schema::open_beam_db(&banks_a_tagged.project_db_path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM facts WHERE id = 'fact_readonly1'", [], |r| r
                .get::<_, i64>(0))
            .unwrap()
            == 0,
        "forgetting a fact must delete the row"
    );

    // 4. Failing remote embedder logs once per session and cleanly falls back to FTS5.
    let mut bad_embed_cfg = cfg.clone();
    bad_embed_cfg.no_embeddings = false;
    bad_embed_cfg.embedding_api_url = Some("http://127.0.0.1:1/embeddings".to_string());
    bad_embed_cfg.embedding_model = Some("broken-embed".to_string());
    let fallback_hits = mnemopi::recall::recall(
        &banks_a_tagged,
        &bad_embed_cfg,
        "sess-embed-fallback",
        "concise Korean",
        None,
    )
    .await
    .expect("recall must not fail when embedder is unreachable");
    assert_eq!(fallback_hits.len(), 1);
    assert!(mnemopi::store::session_had_embedding_warning("sess-embed-fallback"));
}

#[path = "memory_mnemopi_hindsight/hindsight_cases.rs"]
mod hindsight_cases;
#[path = "memory_mnemopi_hindsight/live.rs"]
mod live;
#[path = "memory_mnemopi_hindsight/mnemopi_cases.rs"]
mod mnemopi_cases;
