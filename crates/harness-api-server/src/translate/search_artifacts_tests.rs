//! Coverage for the two stored-record surfaces.
//!
//! Every case seeds its own `HORON_HOME` and asks through
//! `BridgeState::api_request_to_legacy`, the same entry point the socket loop
//! uses, so a passing test proves the dispatch arm as well as the worker.
use super::*;
use horon_agent_harness_api::ApiEvent;
use horon_agent_time::Timestamp;
use serde_json::json;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

struct ScopedHome {
    path: PathBuf,
    previous: Option<OsString>,
    _guard: MutexGuard<'static, ()>,
}

impl ScopedHome {
    fn new(label: &str) -> Self {
        let guard = crate::translate::horon_agent_home_test_lock();
        let previous = std::env::var_os("HORON_HOME");
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "horon-agent-search-artifacts-{label}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create isolated home");
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(path.join("sessions"))
                .expect("create private sessions dir");
        }
        // SAFETY: every test that mutates HORON_HOME holds this lock.
        unsafe { std::env::set_var("HORON_HOME", &path) };
        Self {
            path,
            previous,
            _guard: guard,
        }
    }
}
impl Drop for ScopedHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("HORON_HOME", value) },
            None => unsafe { std::env::remove_var("HORON_HOME") },
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// One stored session in the preserved legacy layout.
fn write_legacy_session(
    home: &Path,
    session_id: &str,
    working_dir: &Path,
    created: Timestamp,
    messages: serde_json::Value,
) {
    let path = home.join("sessions").join(format!("{session_id}.json"));
    std::fs::write(
        &path,
        json!({
            "id": session_id,
            "title": format!("Title for {session_id}"),
            "created_at": created.to_rfc3339(),
            "updated_at": created.to_rfc3339(),
            "working_dir": working_dir,
            "messages": messages,
        })
        .to_string(),
    )
    .expect("write session record");
}

fn user_message(text: &str) -> serde_json::Value {
    json!({"id": "m1", "role": "user", "content": [{"type": "text", "text": text}]})
}
fn tool_use_message(path: &str) -> serde_json::Value {
    json!({"id": "m2", "role": "assistant", "content": [{
        "type": "tool_use", "id": "call-1", "name": "write",
        "input": {"file_path": path, "content": "ignored"}
    }]})
}

fn only_reply(outbound: Vec<Outbound>) -> ApiEvent {
    assert_eq!(outbound.len(), 1, "expected exactly one reply");
    match outbound.into_iter().next().expect("one outbound") {
        Outbound::Reply(frame) => frame.event,
        other => panic!("expected an API reply, got {other:?}"),
    }
}

fn request(req: &str, fields: serde_json::Value) -> Vec<Outbound> {
    let mut frame = json!({"req": req, "id": 7});
    if let (Some(target), Some(fields)) = (frame.as_object_mut(), fields.as_object()) {
        target.extend(fields.clone());
    }
    BridgeState::default().api_request_to_legacy(&frame)
}

fn artifacts(session_id: &str) -> ApiEvent {
    only_reply(request("list_artifacts", json!({"session_id": session_id})))
}

fn entries(event: ApiEvent) -> Vec<ArtifactEntry> {
    match event {
        ApiEvent::Artifacts { artifacts, .. } => artifacts,
        other => panic!("expected artifacts, got {other:?}"),
    }
}

fn touch(path: &Path, bytes: usize, mtime_ms: u64) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    std::fs::write(path, vec![b'x'; bytes]).expect("write file");
    let modified = UNIX_EPOCH + std::time::Duration::from_millis(mtime_ms);
    let file = std::fs::File::options().write(true).open(path).expect("reopen file");
    file.set_modified(modified).expect("set mtime");
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn started_ago(ms: u64) -> Timestamp {
    Timestamp::from_timestamp_millis(now_ms().saturating_sub(ms) as i64).expect("timestamp")
}

#[test]
fn a_transcript_path_outside_the_project_is_never_listed() {
    let home = ScopedHome::new("artifact-escape");
    let project = home.path.join("project");
    std::fs::create_dir_all(&project).expect("project");
    let outside = home.path.join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    touch(&outside.join("secret.png"), 8, now_ms());
    touch(&project.join("kept.png"), 9, now_ms());
    write_legacy_session(
        &home.path,
        "session_escape_1770000005000",
        &project,
        started_ago(120_000),
        json!([
            user_message("look at these"),
            tool_use_message("../../outside/secret.png"),
            tool_use_message(&outside.join("secret.png").display().to_string()),
            tool_use_message("kept.png"),
        ]),
    );

    let found = entries(artifacts("session_escape_1770000005000"));
    assert_eq!(
        found.iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(),
        ["kept.png"],
        "{found:#?}"
    );
}
