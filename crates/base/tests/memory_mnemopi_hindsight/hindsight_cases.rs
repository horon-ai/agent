//! Hindsight backend cases: loopback HTTP server, durable outbox, project scoping,
//! nullable responses, mental models, and clear/sync semantics.

use super::EnvHomeGuard;

#[path = "hindsight_cases/storage_compat.rs"]
mod storage_compat;

use horon_agent_base::config::HindsightConfig;
use horon_agent_base::memory_backends::{ProjectIdentity, hindsight};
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
