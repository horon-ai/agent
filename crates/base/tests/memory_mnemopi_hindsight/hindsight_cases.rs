//! Hindsight backend cases: loopback HTTP server, durable outbox, project scoping,
//! nullable responses, mental models, and clear/sync semantics.

use super::EnvHomeGuard;

#[path = "hindsight_cases/storage_compat.rs"]
mod storage_compat;
use horon_agent_base::config::{Config, HindsightConfig, HindsightScoping, MemoryBackendKind};
use horon_agent_base::memory_backends::{
    ProjectIdentity, RetainItem, SessionMemoryContext, handle_slash_command, hindsight,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct MockHindsightState {
    banks_created: Vec<String>,
    retained_batches: Vec<(String, Value)>,
    mental_models: HashMap<String, Value>,
    refreshed_ids: Vec<String>,
    recall_bodies: Vec<Value>,
    recall_banks: Vec<String>,
    reflect_bodies: Vec<Value>,
    retained_banks: Vec<String>,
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

                let (status, resp_json) = handle_mock_hindsight_route(&st, method, path, body_json).await;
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

async fn handle_mock_hindsight_route(
    state: &Arc<Mutex<MockHindsightState>>,
    method: &str,
    path: &str,
    body: Value,
) -> (&'static str, Value) {
    let path_only = path.split('?').next().unwrap_or(path);
    let segments: Vec<&str> = path_only.trim_start_matches('/').split('/').collect();
    // /v1/default/banks/{bank_id}/...
    if segments.len() < 4 || segments[0] != "v1" || segments[2] != "banks" {
        return ("404 Not Found", json!({ "error": "not found" }));
    }
    let bank_id = segments[3].to_string();
    let tail = &segments[4..];
    if matches!((method, tail), ("POST", ["memories"])) && body.to_string().contains("slow-retain") {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let mut st = state.lock().unwrap();

    match (method, tail) {
        ("PUT", []) => {
            st.banks_created.push(bank_id);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", ["memories"]) => {
            st.retained_banks.push(bank_id.to_string());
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
            st.recall_bodies.push(body.clone());
            st.recall_banks.push(bank_id.to_string());
            let query = body["query"].as_str().unwrap_or("");
            let tags_match = body["tags_match"].as_str().unwrap_or("");
            if query.contains("null-tags") {
                return (
                    "200 OK",
                    json!({
                        "results": [
                            {
                                "id": "hs-null",
                                "text": "Nullable result",
                                "type": null,
                                "tags": null,
                                "scores": { "final": 0.75 }
                            }
                        ]
                    }),
                );
            }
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
            st.reflect_bodies.push(body.clone());
            let query = body["query"].as_str().unwrap_or("");
            ("200 OK", json!({ "text": format!("Reflection answer for: {query}") }))
        }
        ("GET", ["memories", "list"]) => ("200 OK", json!({ "total": st.retained_batches.len(), "items": [] })),
        ("GET", ["mental-models"]) => {
            let mut items: Vec<Value> = st.mental_models.values().cloned().collect();
            items.push(json!({
                "id": "null-model",
                "name": null,
                "source_query": null,
                "content": null,
                "tags": null,
                "max_tokens": null
            }));
            items.push(json!({
                "id": "other-project-model",
                "name": "Other project",
                "source_query": "other",
                "content": "Other project content",
                "tags": ["project:other-project"]
            }));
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

    // `/memory clear` drops only this session's cache: a queued event stays local and is not sent.
    mock_state.lock().unwrap().fail_next_retain_503 = true;
    let (_, pending) = hindsight::retain_items(
        &identity,
        &cfg.hindsight,
        &[RetainItem {
            content: "Queued before clear".to_string(),
            context: None,
            tags: Vec::new(),
            scope: None,
            veracity: None,
        }],
    )
    .await
    .unwrap();
    assert_eq!(pending.deferred, 1);
    assert_eq!(outbox.counts().pending, 1);
    let batches_before_clear = mock_state.lock().unwrap().retained_batches.len();
    let cleared = handle_slash_command(&ctx, &cfg, &["clear".into()], None).await.unwrap();
    assert!(
        cleared.message.contains("pending writes are preserved"),
        "{}",
        cleared.message
    );
    assert_eq!(
        mock_state.lock().unwrap().retained_batches.len(),
        batches_before_clear,
        "clear must not send pending writes to the server"
    );
    assert_eq!(outbox.counts().pending, 1, "clear must keep the queued event");

    // `/memory sync` is the explicit flush: it sends the queued event after clear.
    let synced = handle_slash_command(&ctx, &cfg, &["sync".into()], None).await.unwrap();
    assert!(synced.message.contains("sent=1"), "{}", synced.message);
    assert_eq!(outbox.counts().pending, 0);
}

#[test]
fn hindsight_project_keys_are_collision_free() {
    let _home = EnvHomeGuard::new();
    let root = tempfile::tempdir().unwrap();
    let dir_a = root.path().join("team-a/api");
    let dir_b = root.path().join("team-b/api");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let id_a = ProjectIdentity::from_working_dir(Some(dir_a.to_str().unwrap()));
    let id_b = ProjectIdentity::from_working_dir(Some(dir_b.to_str().unwrap()));
    assert_eq!(id_a.label, "api");
    assert_eq!(id_b.label, "api");

    let cfg = HindsightConfig {
        api_url: "http://127.0.0.1:9".to_string(),
        ..Default::default()
    };
    let scope_a = hindsight::HindsightBankScope::resolve(&id_a, &cfg);
    let scope_b = hindsight::HindsightBankScope::resolve(&id_b, &cfg);

    // Same folder name, different projects: distinct keys, tags and banks; never the ambiguous old tag.
    assert_eq!(scope_a.project_key, hindsight::default_project_key(&id_a));
    assert_ne!(scope_a.project_key, scope_b.project_key);
    assert_ne!(scope_a.recall_tags, scope_b.recall_tags);
    assert_ne!(scope_a.recall_tags, vec!["project:api".to_string()]);

    let per_cfg = HindsightConfig {
        scoping: HindsightScoping::PerProject,
        ..cfg.clone()
    };
    let per_a = hindsight::HindsightBankScope::resolve(&id_a, &per_cfg);
    let per_b = hindsight::HindsightBankScope::resolve(&id_b, &per_cfg);
    assert_eq!(per_a.bank_id, format!("omp-{}", scope_a.project_key));
    assert_ne!(per_a.bank_id, per_b.bank_id);

    // Queued writes for same-named projects land in separate destinations under per-project.
    let outbox_a = hindsight::outbox::HindsightOutbox::for_destination(&per_cfg.api_url, &per_a.bank_id).unwrap();
    let outbox_b = hindsight::outbox::HindsightOutbox::for_destination(&per_cfg.api_url, &per_b.bank_id).unwrap();
    assert_ne!(outbox_a.dir(), outbox_b.dir());
}

#[test]
fn hindsight_project_key_is_stable_across_clones_and_transports() {
    fn checkout(root: &std::path::Path, remote: &str) -> ProjectIdentity {
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(
            root.join(".git/config"),
            format!("[remote \"origin\"]\n\turl = {remote}\n"),
        )
        .unwrap();
        ProjectIdentity::from_working_dir(Some(root.to_str().unwrap()))
    }

    let root = tempfile::tempdir().unwrap();
    let https = checkout(
        &root.path().join("clone-https"),
        "https://github.com/horon-ai/agent.git",
    );
    let ssh = checkout(&root.path().join("clone-ssh"), "git@github.com:horon-ai/agent.git");
    assert_eq!(
        hindsight::default_project_key(&https),
        hindsight::default_project_key(&ssh),
        "the same repository cloned over HTTPS and SSH must share one project key"
    );

    let other = checkout(&root.path().join("other"), "https://github.com/horon-ai/other.git");
    assert_ne!(
        hindsight::default_project_key(&https),
        hindsight::default_project_key(&other)
    );

    let api_a = checkout(&root.path().join("a/api"), "https://github.com/team-a/api.git");
    let api_b = checkout(&root.path().join("b/api"), "https://github.com/team-b/api.git");
    assert_eq!(api_a.label, api_b.label);
    assert_ne!(
        hindsight::default_project_key(&api_a),
        hindsight::default_project_key(&api_b),
        "same folder name and different remotes must not collide"
    );
}

#[tokio::test]
async fn hindsight_accepts_nullable_responses_and_keeps_models_in_scope() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let (base_url, mock_state) = start_mock_hindsight_server().await;
    let cfg = HindsightConfig {
        api_url: base_url,
        mental_models_enabled: true,
        mental_model_auto_seed: true,
        ..Default::default()
    };
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));

    // `tags: null`, `type: null` and the current `scores.final` shape must not drop the result.
    let hits = hindsight::recall(&identity, &cfg, "null-tags").await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].content, "Nullable result");
    assert_eq!(hits[0].kind, "world");
    assert!(hits[0].tags.is_empty());
    assert!((hits[0].score - 0.75).abs() < f64::EPSILON);

    // A mental model with null content/tags/name stays visible; another project's model does not.
    let models = hindsight::bootstrap_session(&identity, &cfg).await.unwrap();
    assert!(models.iter().any(|m| m.id == "null-model"));
    assert!(!models.iter().any(|m| m.id == "other-project-model"));
    assert_eq!(
        mock_state.lock().unwrap().banks_created,
        vec!["omp".to_string()],
        "bootstrap must not create a second bank"
    );
}

#[tokio::test]
async fn hindsight_outbox_serializes_concurrent_drains() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let (base_url, mock_state) = start_mock_hindsight_server().await;
    let cfg = HindsightConfig {
        api_url: base_url,
        ..Default::default()
    };
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let ids = hindsight::enqueue_items(
        &identity,
        &cfg,
        &[RetainItem {
            content: "slow-retain event".to_string(),
            context: None,
            tags: Vec::new(),
            scope: None,
            veracity: None,
        }],
    )
    .unwrap();
    assert_eq!(ids.len(), 1);

    let scope = hindsight::HindsightBankScope::resolve(&identity, &cfg);
    let outbox = hindsight::outbox::HindsightOutbox::for_destination(&cfg.api_url, &scope.bank_id).unwrap();
    let api = hindsight::client::HindsightApi::from_config(&cfg);
    let (first, second) = tokio::join!(
        outbox.drain(&api, &scope.bank_id, false),
        outbox.drain(&api, &scope.bank_id, false)
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.sent + second.sent, 1, "the event must be sent exactly once");
    assert_eq!(
        first.deferred + second.deferred,
        1,
        "the contended drainer must back off instead of re-sending"
    );
    assert_eq!(mock_state.lock().unwrap().retained_batches.len(), 1);
    assert_eq!(outbox.counts().pending, 0);
}

#[tokio::test]
async fn hindsight_recall_and_reflect_redact_before_leaving_the_process() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let (base_url, mock_state) = start_mock_hindsight_server().await;
    let cfg = HindsightConfig {
        api_url: base_url,
        ..Default::default()
    };
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let fake_aws = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    let query = format!(
        "<memories>\ninjected recalled block\n</memories> recent turn used {fake_aws} while editing Cargo.lock"
    );
    let context = format!("<mental_models>\nstale model\n</mental_models> context with {fake_aws}");

    hindsight::recall(&identity, &cfg, &query).await.unwrap();
    hindsight::reflect(&identity, &cfg, &query, Some(&context))
        .await
        .unwrap();

    let state = mock_state.lock().unwrap();
    assert_eq!(state.recall_bodies.len(), 1);
    assert_eq!(state.reflect_bodies.len(), 1);
    let sent_query = state.recall_bodies[0]["query"].as_str().unwrap_or_default();
    assert!(!sent_query.contains(&fake_aws), "recall leaked a secret: {sent_query}");
    assert!(
        !sent_query.contains("<memories>"),
        "recall leaked a protocol block: {sent_query}"
    );
    assert!(!sent_query.contains("injected recalled block"));
    assert!(sent_query.contains("Cargo.lock"));

    let sent_reflect = state.reflect_bodies[0]["query"].as_str().unwrap_or_default();
    let sent_context = state.reflect_bodies[0]["context"].as_str().unwrap_or_default();
    assert!(
        !sent_reflect.contains(&fake_aws),
        "reflect leaked a secret: {sent_reflect}"
    );
    assert!(!sent_reflect.contains("<memories>"));
    assert!(
        !sent_context.contains(&fake_aws),
        "reflect context leaked a secret: {sent_context}"
    );
    assert!(!sent_context.contains("<mental_models>"));
    assert!(!sent_context.contains("stale model"));
    assert!(sent_context.contains("context with"));
}
