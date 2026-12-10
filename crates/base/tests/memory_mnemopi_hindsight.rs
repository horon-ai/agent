//! Behavioral integration tests for `mnemopi` (SQLite BEAM + FTS5 + scoping +
//! preview clipping + `memory_edit` + embedding fallback) and `hindsight`
//! (loopback HTTP server + durable outbox + quarantine + mental models + LCS diff).

use horon_agent_base::config::{
    Config, HindsightConfig, HindsightScoping, MemoryBackendKind, MnemopiConfig, MnemopiLlmMode, MnemopiScoping,
};
use horon_agent_base::memory_backends::{
    MemoryEditRequest, ProjectIdentity, RetainItem, SessionMemoryContext, handle_slash_command, hindsight, mnemopi,
    prepare_turn_memory, tool_memory_edit,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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
    // and `fact` rows return `not_editable`.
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

    // Insert a derived `fact` row and confirm `memory_edit` refuses it as `not_editable`.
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
    assert_eq!(fact_edit.status, "not_editable");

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

#[derive(Default)]
struct MockHindsightState {
    banks_created: Vec<String>,
    retained_batches: Vec<(String, Value)>,
    mental_models: HashMap<String, Value>,
    refreshed_ids: Vec<String>,
    reject_next_retain_422: bool,
    fail_next_retain_503: bool,
}

async fn start_mock_hindsight_server() -> (String, Arc<Mutex<MockHindsightState>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(Mutex::new(MockHindsightState::default()));
    let state_clone = Arc::clone(&state);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let st = Arc::clone(&state_clone);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(hend) = header_end
                        && buf.len() >= hend + content_len
                    {
                        break;
                    }
                }
                let Some(hend) = header_end else {
                    return;
                };
                let head = String::from_utf8_lossy(&buf[..hend]);
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let body_str = String::from_utf8_lossy(&buf[hend..hend + content_len]);
                let body_json: Value = serde_json::from_str(&body_str).unwrap_or_else(|_| json!({}));

                let (status, resp_json) = handle_mock_hindsight_route(&st, method, path, body_json);
                let resp_body = resp_json.to_string();
                let http = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(http.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), state)
}

fn handle_mock_hindsight_route(
    state: &Arc<Mutex<MockHindsightState>>,
    method: &str,
    path: &str,
    body: Value,
) -> (&'static str, Value) {
    let mut st = state.lock().unwrap();
    let path_only = path.split('?').next().unwrap_or(path);
    let segments: Vec<&str> = path_only.trim_start_matches('/').split('/').collect();
    // /v1/default/banks/{bank_id}/...
    if segments.len() < 4 || segments[0] != "v1" || segments[2] != "banks" {
        return ("404 Not Found", json!({ "error": "not found" }));
    }
    let bank_id = segments[3].to_string();
    let tail = &segments[4..];

    match (method, tail) {
        ("PUT", []) => {
            st.banks_created.push(bank_id);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", ["memories"]) => {
            if st.reject_next_retain_422 {
                st.reject_next_retain_422 = false;
                return ("422 Unprocessable Entity", json!({ "error": "payload rejected" }));
            }
            if st.fail_next_retain_503 {
                st.fail_next_retain_503 = false;
                return ("503 Service Unavailable", json!({ "error": "busy" }));
            }
            st.retained_batches.push((bank_id, body));
            ("200 OK", json!({ "accepted": true }))
        }
        ("POST", ["memories", "recall"]) => {
            let query = body["query"].as_str().unwrap_or("");
            let tags_match = body["tags_match"].as_str().unwrap_or("");
            (
                "200 OK",
                json!({
                    "results": [
                        {
                            "id": "hs-doc-1",
                            "content": format!("Recalled for '{query}' (tags_match={tags_match})"),
                            "type": "world",
                            "score": 0.92,
                            "tags": body["tags"].clone()
                        }
                    ]
                }),
            )
        }
        ("POST", ["reflect"]) => {
            let query = body["query"].as_str().unwrap_or("");
            ("200 OK", json!({ "text": format!("Reflection answer for: {query}") }))
        }
        ("GET", ["memories", "list"]) => ("200 OK", json!({ "total": st.retained_batches.len(), "items": [] })),
        ("GET", ["mental-models"]) => {
            let items: Vec<Value> = st.mental_models.values().cloned().collect();
            ("200 OK", json!({ "items": items }))
        }
        ("POST", ["mental-models"]) => {
            let id = body["id"].as_str().unwrap_or("unknown").to_string();
            let mut rec = body.clone();
            rec["content"] = Value::String(format!("Mental model content for {id}"));
            st.mental_models.insert(id, rec.clone());
            ("201 Created", rec)
        }
        ("GET", ["mental-models", id]) => match st.mental_models.get(*id) {
            Some(rec) => ("200 OK", rec.clone()),
            None => ("404 Not Found", json!({ "error": "missing" })),
        },
        ("POST", ["mental-models", id, "refresh"]) => {
            st.refreshed_ids.push((*id).to_string());
            ("200 OK", json!({ "refreshed": id }))
        }
        ("GET", ["mental-models", _id, "history"]) => (
            "200 OK",
            json!({
                "history": [
                    { "version": 1, "content": "line a\nline b", "created_at": "2026-12-01T00:00:00Z" },
                    { "version": 2, "content": "line a\nline c", "created_at": "2026-12-10T00:00:00Z" }
                ]
            }),
        ),
        ("DELETE", ["mental-models", id]) => {
            st.mental_models.remove(*id);
            ("200 OK", json!({ "deleted": id }))
        }
        _ => ("404 Not Found", json!({ "error": "unhandled route" })),
    }
}

#[tokio::test]
async fn hindsight_outbox_quarantine_retry_scoping_mental_models_and_clear_semantics() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let (base_url, mock_state) = start_mock_hindsight_server().await;

    let mut cfg = Config::default();
    cfg.memory.backend = Some(MemoryBackendKind::Hindsight);
    cfg.hindsight = HindsightConfig {
        api_url: base_url.clone(),
        api_token: Some("secret-bearer-token-do-not-write-to-disk".to_string()),
        scoping: HindsightScoping::PerProjectTagged,
        global_scope: true,
        mental_models_enabled: true,
        mental_model_auto_seed: true,
        ..Default::default()
    };

    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let scope = hindsight::HindsightBankScope::resolve(&identity, &cfg.hindsight);
    assert_eq!(scope.bank_id, "omp");
    assert_eq!(scope.recall_tags_match, Some("any"));

    // 1. Outbox transient 503 defers cleanly without leaking bearer token to disk, then succeeds on retry.
    let fake_aws = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    mock_state.lock().unwrap().fail_next_retain_503 = true;
    let (ids, first_drain) = hindsight::retain_items(
        &identity,
        &cfg.hindsight,
        &[RetainItem {
            content: format!("Project rule: keep {fake_aws} out of logs."),
            context: None,
            tags: vec!["security".to_string()],
            scope: None,
            veracity: None,
        }],
    )
    .await
    .unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(first_drain.sent, 0);
    assert_eq!(first_drain.deferred, 1);

    let outbox = hindsight::outbox::HindsightOutbox::for_destination(&base_url, &scope.bank_id).unwrap();
    let pending_file = std::fs::read_dir(outbox.dir())
        .unwrap()
        .flatten()
        .find(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
        .expect("pending outbox file must exist on disk")
        .path();
    let disk_json = std::fs::read_to_string(&pending_file).unwrap();
    assert!(
        !disk_json.contains("secret-bearer-token"),
        "token must never be written to outbox"
    );
    assert!(!disk_json.contains(&fake_aws), "secrets must be redacted in outbox");

    // Force retry succeeds and clears pending file.
    let api = hindsight::client::HindsightApi::from_config(&cfg.hindsight);
    let second_drain = outbox.drain(&api, &scope.bank_id, true).await.unwrap();
    assert_eq!(second_drain.sent, 1);
    assert_eq!(second_drain.pending_remaining, 0);

    // 2. HTTP 422 permanently moves rejected item into `quarantine/`.
    mock_state.lock().unwrap().reject_next_retain_422 = true;
    let (_, q_drain) = hindsight::retain_items(
        &identity,
        &cfg.hindsight,
        &[RetainItem {
            content: "Rejected batch payload".to_string(),
            context: None,
            tags: vec![],
            scope: Some("global".to_string()),
            veracity: None,
        }],
    )
    .await
    .unwrap();
    assert_eq!(q_drain.quarantined, 1);
    assert_eq!(outbox.counts().quarantined, 1);

    // 3. Recall and Reflect hit loopback server with `tags_match = "any"`.
    let hits = hindsight::recall(&identity, &cfg.hindsight, "security policy")
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("tags_match=any"), "{}", hits[0].content);
    let refl = hindsight::reflect(&identity, &cfg.hindsight, "summarize security", None)
        .await
        .unwrap();
    assert!(refl.contains("summarize security"));

    // 4. Mental model auto-seed + all `/memory mm` subcommands + LCS diff + `/memory clear` preserving remote bank.
    let ctx = SessionMemoryContext {
        session_id: "sess-hs".to_string(),
        parent_session_id: None,
        working_dir: Some(project.path().to_string_lossy().to_string()),
        is_protocol_mode: false,
        memory_enabled: true,
        backend_override: None,
        ephemeral: false,
    };
    let seeded = handle_slash_command(&ctx, &cfg, &["mm".into(), "seed".into()], None)
        .await
        .unwrap();
    assert!(seeded.message.contains("Seeded 3 missing"), "{}", seeded.message);

    // Second seed is create-only (0 newly created).
    let seeded_again = handle_slash_command(&ctx, &cfg, &["mm".into(), "seed".into()], None)
        .await
        .unwrap();
    assert!(
        seeded_again.message.contains("Seeded 0 missing"),
        "{}",
        seeded_again.message
    );

    let listed = handle_slash_command(&ctx, &cfg, &["mm".into(), "list".into()], None)
        .await
        .unwrap();
    assert!(listed.message.contains("user-preferences"));
    assert!(listed.message.contains("project-conventions-"));

    let shown = handle_slash_command(
        &ctx,
        &cfg,
        &["mm".into(), "show".into(), "user-preferences".into()],
        None,
    )
    .await
    .unwrap();
    assert!(shown.message.contains("Mental model content for user-preferences"));

    let refreshed = handle_slash_command(
        &ctx,
        &cfg,
        &["mm".into(), "refresh".into(), "user-preferences".into()],
        None,
    )
    .await
    .unwrap();
    assert!(refreshed.message.contains("Refreshed mental model 'user-preferences'"));

    let hist = handle_slash_command(
        &ctx,
        &cfg,
        &["mm".into(), "history".into(), "user-preferences".into()],
        None,
    )
    .await
    .unwrap();
    assert!(
        hist.message.contains("- line b"),
        "LCS diff missing removal: {}",
        hist.message
    );
    assert!(
        hist.message.contains("+ line c"),
        "LCS diff missing addition: {}",
        hist.message
    );

    let reloaded = handle_slash_command(&ctx, &cfg, &["mm".into(), "reload".into()], None)
        .await
        .unwrap();
    assert!(reloaded.refresh_prompt);

    let deleted = handle_slash_command(
        &ctx,
        &cfg,
        &["mm".into(), "delete".into(), "user-preferences".into()],
        None,
    )
    .await
    .unwrap();
    assert!(deleted.message.contains("Deleted mental model 'user-preferences'"));

    // `/memory clear` flushes outbox and clears local cache while preserving remote Hindsight bank.
    let cleared = handle_slash_command(&ctx, &cfg, &["clear".into()], None).await.unwrap();
    assert!(cleared.message.contains("remote bank preserved"), "{}", cleared.message);
    assert_eq!(mock_state.lock().unwrap().retained_batches.len(), 1);
}
