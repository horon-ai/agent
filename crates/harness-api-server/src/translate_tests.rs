use super::*;
use rusqlite::Connection;

fn task7_list(include_archived: bool, limit: Option<usize>) -> Vec<SessionInfo> {
    let event = only_reply_event(BridgeState::default().api_request_to_legacy(
        &json!({"req":"list_sessions","id":77,"include_archived":include_archived,"limit":limit}),
    ));
    match event {
        ApiEvent::Sessions { sessions } => sessions,
        other => panic!("expected sessions, got {other:?}"),
    }
}

#[test]
fn archive_of_a_session_owned_by_another_process_reports_an_error_and_writes_nothing() {
    let home = ScopedHoronAgentHome::new("archive-busy");
    let root = home.path.canonicalize().unwrap().join("sessions");
    let id = store::SessionId::parse("busy_session").unwrap();
    let paths = store::SessionPaths::new(root);
    let draft = store::EventDraft::new(
        id.clone(),
        store::EventId::new_v4(),
        None,
        store::OriginId::new_v4(),
        store::SessionMetadata::default().created_at,
        store::EventKind::new(store::KnownEventKind::SessionCreated),
        json!(store::SessionCreatedPayload {
            branch_root: false,
            reset_provenance: None,
            metadata: store::SessionMetadata::default(),
        }),
    )
    .seal()
    .unwrap();
    let mut owner = store::BlockingWriter::open(paths.clone(), id.clone()).unwrap();
    owner.append(&draft).unwrap();
    let before = std::fs::read(paths.events_log(&id).unwrap()).unwrap();

    let mut bridge = BridgeState::default();
    let reply = only_reply_event(
        bridge.api_request_to_legacy(&json!({"req":"archive_session","id":93,"session_id":"busy_session"})),
    );
    match reply {
        ApiEvent::Error { message, .. } => {
            assert!(
                message.contains("busy"),
                "the refusal must name the real cause: {message}"
            );
        }
        other => panic!("a live writer must not be reported as success, got {other:?}"),
    }
    assert!(
        !home.path.join("sdk-archive.json").exists(),
        "a refused archive must not hide the session on this host"
    );
    let after = std::fs::read(paths.events_log(&id).unwrap()).unwrap();
    assert_eq!(before, after, "a refused archive must not touch the log");

    drop(owner);
    let mut idle = BridgeState::default();
    assert!(matches!(
        only_reply_event(
            idle.api_request_to_legacy(&json!({"req":"archive_session","id":94,"session_id":"busy_session"}))
        ),
        ApiEvent::Ok
    ));
    let recorded = std::fs::read(paths.events_log(&id).unwrap()).unwrap();
    assert_eq!(
        recorded.iter().filter(|byte| **byte == b'\n').count(),
        before.iter().filter(|byte| **byte == b'\n').count() + 1,
        "the same request succeeds once the owner is idle"
    );
}

#[test]
fn task7_event_save_list_todo_titles_archive_and_edit_stats_survive_restart() {
    use horon_agent_base::{
        message::{ContentBlock, Role},
        session::Session,
        todo,
    };
    let home = ScopedHoronAgentHome::new("task7-lifecycle");
    let mut session = Session::create_with_id("task7_lifecycle".into(), None, None);
    session.working_dir = Some(home.path.to_string_lossy().into_owned());
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "first generated prompt".into(),
            cache_control: None,
        }],
    );
    session.last_active_at = Some(session.created_at);
    session.save().unwrap();
    let original_path = session.event_log_path().unwrap();
    let original = std::fs::read(&original_path).unwrap();
    let main = task7_list(false, None).remove(0);
    assert_eq!(main.title.as_deref(), Some("first generated prompt"));
    assert!(!main.has_parent);

    let todos = serde_json::from_value::<Vec<todo::TodoItem>>(
        json!([{"content":"todo title","status":"in_progress","priority":"medium","id":"task7-todo"}]),
    )
    .unwrap();
    todo::save_todos(&session.id, &todos).unwrap();
    assert_eq!(task7_list(false, None)[0].title.as_deref(), Some("todo title"));
    session.saved = true;
    session.save_label = Some("saved title".into());
    session.save().unwrap();
    assert_eq!(task7_list(false, Some(0))[0].title.as_deref(), Some("saved title"));
    session.rename_title(Some("custom title".into()));
    session.save().unwrap();
    let row = task7_list(false, None).remove(0);
    assert_eq!(row.title.as_deref(), Some("custom title"));
    assert_eq!(row.updated_at_ms, Some(session.updated_at.timestamp_millis()));
    // The listing reports the newest activity: the pinned binding or the later event log time.
    let logged = session.updated_at.timestamp_millis();
    let pinned = session.last_active_at.map_or(logged, |at| at.timestamp_millis());
    assert_eq!(row.last_active_at_ms, Some(logged.max(pinned)));
    assert_eq!(row.working_dir, session.working_dir);
    assert_eq!(row.status, "idle");
    assert!(!row.user_connected);

    let stats = horon_agent_harness_api::SessionEditStats {
        added: 7,
        removed: 3,
        approximate: false,
    };
    horon_agent_harness_api::record_session_edit(&home.path.join("sessions"), &session.id, stats).unwrap();
    assert_eq!(task7_list(false, None)[0].edit_stats, Some(stats));
    assert!(home.path.join("sessions/edit-stats/task7_lifecycle.lock").is_file());

    // Release the writer so the bridge can take it for the archive.
    let session_id = session.id.clone();
    drop(session);
    let mut bridge = BridgeState::default();
    assert!(matches!(
        only_reply_event(
            bridge.api_request_to_legacy(&json!({"req":"archive_session","id":80,"session_id":session_id}),)
        ),
        ApiEvent::Ok
    ));
    assert!(task7_list(false, None).is_empty());
    assert!(task7_list(true, None)[0].archived);
    assert!(matches!(
        only_reply_event(
            bridge.api_request_to_legacy(&json!({"req":"restore_session","id":81,"session_id":session_id}),)
        ),
        ApiEvent::Ok
    ));
    assert!(!task7_list(false, None)[0].archived);
    let mut session = Session::load(&session_id).unwrap();
    session.rename_title(None);
    session.saved = false;
    session.save().unwrap();
    assert_eq!(task7_list(false, None)[0].title.as_deref(), Some("todo title"));
    todo::save_todos(&session.id, &[]).unwrap();
    let row = task7_list(false, None).remove(0);
    assert_eq!(row.title.as_deref(), Some("first generated prompt"));
    drop(session);
    let restored = Session::load("task7_lifecycle").unwrap();
    assert_eq!(restored.history_messages().unwrap().len(), 1);
    let mut task = Session::create_with_id("worker".into(), Some(session_id), Some("task".into()));
    task.save().unwrap();
    let worker = task7_list(false, None)
        .into_iter()
        .find(|s| s.session_id == "worker")
        .unwrap();
    assert!(worker.has_parent && worker.parent_session_id.is_none());
    assert!(std::fs::read(original_path).unwrap().starts_with(&original));
    for suffix in ["", "-wal", "-shm"] {
        assert!(!home.path.join(format!("session-metadata-v1.sqlite3{suffix}")).exists());
    }
}

#[test]
fn task7_same_home_migrated_and_event_sessions_work_with_unreadable_database() {
    use horon_agent_base::{
        message::{ContentBlock, Role},
        session::Session,
        todo,
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let home = ScopedHoronAgentHome::new("task7-mixed-home");
    let mut fresh = Session::create_with_id("fresh_event".into(), None, None);
    fresh.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "fresh prompt".into(),
            cache_control: None,
        }],
    );
    fresh.save().unwrap();
    let fresh_bytes = std::fs::read(fresh.event_log_path().unwrap()).unwrap();
    let legacy_path = home.path.join("sessions/legacy_mixed.json");
    let legacy = json!({
        "id":"legacy_mixed", "created_at":"2020-01-01T00:00:00Z",
        "updated_at":"2020-01-02T00:00:00Z", "working_dir":"/legacy/fallback",
        "saved":true, "save_label":"legacy label",
        "messages":[{"id":"m1","role":"user","content":[{"type":"text","text":"old prompt"}]}]
    })
    .to_string();
    std::fs::write(&legacy_path, legacy.as_bytes()).unwrap();
    let connection = legacy_index_fixture(&home.path);
    connection
        .execute_batch(
            "INSERT INTO recent_sessions(session_id,generated_title,saved,updated_at_ms)
         VALUES('legacy_mixed','old generated',1,1000);",
        )
        .unwrap();
    drop(connection);
    let connection = Connection::open(home.path.join("session-metadata-v1.sqlite3")).unwrap();
    migrate_index_fixture(&home.path, &connection);
    drop(connection);
    let database = home.path.join("session-metadata-v1.sqlite3");
    let database_bytes = std::fs::read(&database).unwrap();
    let permissions = std::fs::metadata(&database).unwrap().permissions();
    std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o000)).unwrap();
    let blocked = std::fs::metadata(&database).unwrap();

    let mut restored = Session::load("legacy_mixed").unwrap();
    assert_eq!(restored.history_messages().unwrap().len(), 1);
    assert_eq!(restored.save_label.as_deref(), Some("legacy label"));
    assert_eq!(restored.working_dir.as_deref(), Some("/legacy/fallback"));
    todo::save_todos(
        &restored.id,
        &serde_json::from_value::<Vec<todo::TodoItem>>(
            json!([{"content":"updated todo","status":"in_progress","priority":"medium","id":"task7-updated"}]),
        )
        .unwrap(),
    )
    .unwrap();
    restored.rename_title(Some("changed after migration".into()));
    restored.save().unwrap();
    let rows = task7_list(false, None);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.iter()
            .find(|row| row.session_id == "legacy_mixed")
            .unwrap()
            .title
            .as_deref(),
        Some("changed after migration")
    );
    assert_eq!(
        rows.iter()
            .find(|row| row.session_id == "fresh_event")
            .unwrap()
            .title
            .as_deref(),
        Some("fresh prompt")
    );
    restored.save_label = None;
    restored.working_dir = None;
    restored.save().unwrap();
    let restarted_rows = task7_list(false, None);
    let cleared = restarted_rows
        .iter()
        .find(|row| row.session_id == "legacy_mixed")
        .unwrap();
    assert_eq!(cleared.save_label, None);
    assert_eq!(cleared.working_dir, None);

    let after = std::fs::metadata(&database).unwrap();
    assert_eq!(
        (
            blocked.ino(),
            blocked.len(),
            blocked.mtime(),
            blocked.ctime(),
            blocked.mode()
        ),
        (after.ino(), after.len(), after.mtime(), after.ctime(), after.mode())
    );
    assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy.as_bytes());
    assert_eq!(std::fs::read(fresh.event_log_path().unwrap()).unwrap(), fresh_bytes);
    std::fs::set_permissions(&database, permissions).unwrap();
    assert_eq!(std::fs::read(database).unwrap(), database_bytes);
    for suffix in ["-wal", "-shm"] {
        assert!(!home.path.join(format!("session-metadata-v1.sqlite3{suffix}")).exists());
    }
}

fn legacy_index_fixture(home: &Path) -> Connection {
    let connection = Connection::open(home.join("session-metadata-v1.sqlite3")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE recent_sessions (
        session_id TEXT PRIMARY KEY NOT NULL, working_dir TEXT, generated_title TEXT,
        custom_title TEXT, todo_title TEXT, saved INTEGER NOT NULL DEFAULT 0,
        updated_at_ms INTEGER NOT NULL, last_active_at_ms INTEGER, save_label TEXT
    )",
        )
        .unwrap();
    connection
}

fn migrate_index_fixture(home: &Path, connection: &Connection) {
    use std::os::unix::fs::PermissionsExt;
    let home = home.canonicalize().unwrap();
    let sessions = home.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut query = connection
        .prepare("SELECT session_id FROM recent_sessions ORDER BY session_id")
        .unwrap();
    let ids = query
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let paths = store::SessionPaths::new(sessions);
    for id in ids {
        store::legacy::LegacySource::new(&home, store::SessionId::parse(id).unwrap())
            .unwrap()
            .migrate(&paths)
            .unwrap();
    }
    store::legacy::require_index_migration(&paths).unwrap();
}

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

pub(super) struct ScopedHoronAgentHome {
    pub(super) path: PathBuf,
    previous: Option<OsString>,
    _guard: MutexGuard<'static, ()>,
}

impl ScopedHoronAgentHome {
    pub(super) fn new(label: &str) -> Self {
        let guard = horon_agent_home_test_lock();
        let previous = std::env::var_os("HORON_HOME");
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "horon-agent-harness-api-{label}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create isolated HORON_HOME");
        // The session store's safe-path check refuses any symlinked component, and
        // `std::env::temp_dir()` is `/var/folders/...` on macOS, where `/var` is a
        // symlink to `private/var`. Hand the store the canonical spelling.
        let path = path.canonicalize().expect("canonicalize isolated HORON_HOME");
        // SAFETY: all tests in this module that mutate HORON_HOME share `LOCK`,
        // and this guard restores the prior value before it is released.
        unsafe { std::env::set_var("HORON_HOME", &path) };
        Self {
            path,
            previous,
            _guard: guard,
        }
    }
}

impl Drop for ScopedHoronAgentHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("HORON_HOME", value) },
            None => unsafe { std::env::remove_var("HORON_HOME") },
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write_session_record(home: &Path, session_id: &str, working_dir: &Path) -> PathBuf {
    write_session_record_with_titles(home, session_id, working_dir, None, None)
}

fn write_session_record_with_titles(
    home: &Path,
    session_id: &str,
    working_dir: &Path,
    title: Option<&str>,
    custom_title: Option<&str>,
) -> PathBuf {
    let sessions = home.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions directory");
    let path = sessions.join(format!("{session_id}.json"));
    std::fs::write(
        &path,
        json!({
            "working_dir": working_dir,
            "title": title,
            "custom_title": custom_title,
            "messages": [{"role": "user", "content": "hello"}],
        })
        .to_string(),
    )
    .expect("write session record");
    path
}

pub(super) fn only_reply_event(outbound: Vec<Outbound>) -> ApiEvent {
    assert_eq!(outbound.len(), 1, "expected exactly one reply");
    match outbound.into_iter().next().expect("one outbound") {
        Outbound::Reply(frame) => frame.event,
        other => panic!("expected API reply, got {other:?}"),
    }
}

fn state_with_session() -> BridgeState {
    BridgeState {
        session_id: Some("s1".into()),
        ..Default::default()
    }
}

#[test]
fn send_message_then_done_becomes_turn_done() {
    let mut state = state_with_session();
    let out =
        state.api_request_to_legacy(&json!({"req": "send_message", "id": 2, "session_id": "s1", "content": "hi"}));
    let Outbound::Legacy(message) = &out[0] else {
        panic!("expected legacy outbound");
    };
    assert_eq!(message["type"], "message");
    let legacy_id = message["id"].as_u64().unwrap();

    let deltas = state.legacy_event_to_api(&json!({"type": "text_delta", "text": "yo"}));
    assert!(matches!(
        &deltas[0].event,
        ApiEvent::TextDelta { session_id, text, .. } if session_id == "s1" && text == "yo"
    ));

    let done = state.legacy_event_to_api(&json!({"type": "done", "id": legacy_id}));
    assert!(matches!(
        &done[1].event,
        ApiEvent::TurnDone { session_id, .. } if session_id == "s1"
    ));
    assert!(matches!(&done[0].event, ApiEvent::TextDone { .. }));
}

fn ids_state() -> BridgeState {
    BridgeState {
        session_id: Some("s1".into()),
        soft_interrupt_ids_supported: true,
        ..Default::default()
    }
}

pub(super) fn legacy_out(out: &[Outbound]) -> &serde_json::Value {
    match out {
        [Outbound::Legacy(value)] => value,
        other => panic!("expected one legacy frame, got {other:?}"),
    }
}

#[test]
fn soft_interrupt_injected_closes_open_text_and_carries_ids() {
    let mut state = ids_state();
    state.legacy_event_to_api(&json!({"type": "text_delta", "text": "working on it"}));
    let frames = state.legacy_event_to_api(&json!({
        "type": "soft_interrupt_injected",
        "content": "first\n\nsecond",
        "point": "D",
        "client_ids": ["f1", "f2"],
    }));
    assert!(
        matches!(&frames[..], [text, interrupt]
        if matches!(&text.event, ApiEvent::TextDone { .. })
            && serde_json::to_value(&interrupt.event).unwrap() == json!({
                "ev": "soft_interrupt_injected", "session_id": "s1",
                "client_ids": ["f1", "f2"], "point": "D", "text": "first\n\nsecond"
            })),
        "{frames:?}"
    );
    let frames = state.legacy_event_to_api(&json!({"type": "peer_user_message", "content": "from elsewhere"}));
    assert_eq!(
        serde_json::to_value(&frames[0].event).unwrap(),
        json!({"ev": "peer_user_message", "session_id": "s1", "text": "from elsewhere"})
    );

    for (point, role, expected_notice) in [
        ("B", "background_task", None),
        ("native_tool_retry", "system", Some("Retrying natively")),
    ] {
        let frames = state.legacy_event_to_api(&json!({
            "type": "soft_interrupt_injected", "point": point,
            "display_role": role, "content": "Retrying natively",
        }));
        assert!(
            matches!(&frames[..], [frame] if matches!(&frame.event,
            ApiEvent::SoftInterruptInjected { client_ids, display_role, point: actual, notice, text: None, .. }
                if client_ids.is_empty() && display_role.as_deref() == Some(role)
                    && actual == point && notice.as_deref() == expected_notice)),
            "{frames:?}"
        );
    }
}

/// The legacy protocol has no session field, so a request naming a *different*
/// session than the attached one would be applied to the attached one. A
/// `clear` or `rewind` aimed at the wrong id would then destroy a transcript
/// the caller never named.
#[test]
fn requests_for_another_session_do_not_hit_the_attached_one() {
    let mut state = state_with_session();
    let out = state.api_request_to_legacy(&json!({
        "req": "clear",
        "id": 9,
        "session_id": "some_other_session",
    }));
    let Outbound::Reply(frame) = &out[0] else {
        panic!("clear for another session must not reach the daemon");
    };
    match &frame.event {
        ApiEvent::Error { code, message, .. } => {
            assert_eq!(*code, ErrorCode::UnknownSession);
            assert!(message.contains("s1") && message.contains("some_other_session"));
        }
        other => panic!("expected an error frame, got {other:?}"),
    }
}

/// A create or an attach on the wire moves the connection before the next
/// request arrives, so a message for the old session would run in the new one.
#[test]
fn a_message_sent_while_the_connection_moves_does_not_run_in_the_new_session() {
    for moving in [
        json!({"req": "create_session", "id": 1}),
        json!({"req": "attach_session", "id": 1, "session_id": "s2"}),
    ] {
        let mut state = state_with_session();
        let sent = state.api_request_to_legacy(&moving);
        assert!(matches!(sent[0], Outbound::Legacy(_)), "{sent:?}");
        let out = state.api_request_to_legacy(&json!({
            "req": "send_message", "id": 2, "session_id": "s1", "content": "for s1",
        }));
        assert!(
            matches!(
                only_reply_event(out),
                ApiEvent::Error { code: ErrorCode::UnknownSession, message, .. } if message.contains("one connection")
            ),
            "{moving}"
        );
    }

    // The first message may follow a create without waiting for the answer.
    let mut state = BridgeState::default();
    state.api_request_to_legacy(&json!({"req": "create_session", "id": 1}));
    let out = state.api_request_to_legacy(&json!({"req": "send_message", "id": 2, "session_id": "", "content": "hi"}));
    assert!(matches!(out[0], Outbound::Legacy(_)), "{out:?}");
}

/// A reload answers with its result and a `done`, and neither ends the turn
/// this connection is watching.
#[test]
fn the_done_of_a_reload_ends_no_turn() {
    let mut state = state_with_session();
    state.runtime_commands_supported = true;
    state.legacy_event_to_api(&json!({"type": "text_delta", "text": "working"}));
    let sent = state.api_request_to_legacy(&json!({
        "req": "runtime_command", "id": 1, "session_id": "s1", "command": "server_reload",
    }));
    let Outbound::Legacy(request) = &sent[0] else {
        panic!("{sent:?}");
    };
    let id = request["id"].clone();
    assert!(state.legacy_event_to_api(&json!({"type": "done", "id": id})).is_empty());
    let end = state.legacy_event_to_api(&json!({"type": "done", "id": 0}));
    assert!(
        matches!(end.last().map(|frame| &frame.event), Some(ApiEvent::TurnDone { .. })),
        "{end:?}"
    );
}

// --- Capabilities added to close the API coverage gaps --------------------

/// A session id becomes a filesystem path, so it must be treated as untrusted.
///
/// The id arrives straight off the wire and is interpolated into
/// `<home>/sessions/<id>.json`. Without validation, a traversal id is a
/// readable path, and `peek_session` returns whatever it finds there.
#[test]
fn a_session_id_cannot_escape_the_sessions_directory() {
    for hostile in [
        "../../../etc/passwd",
        "../.ssh/id_rsa",
        "a/b",
        "a\\b",
        "..",
        "",
        "with space",
        "semi;colon",
    ] {
        assert!(
            BridgeState::session_record_path(hostile).is_none(),
            "`{hostile}` must not resolve to a session record path"
        );
    }
}

#[test]
fn archive_restore_and_retention_are_reversible_and_owner_only() {
    let home = ScopedHoronAgentHome::new("archive");
    let root = home.path.join("project");
    std::fs::create_dir_all(&root).unwrap();
    write_session_record(&home.path, "recent_session", &root);
    let old_record = write_session_record(&home.path, "old_session", &root);
    let old_time = SystemTime::now() - std::time::Duration::from_secs(3 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&old_record)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(old_time))
        .unwrap();

    let mut state = BridgeState::default();
    assert!(matches!(
        only_reply_event(state.api_request_to_legacy(&json!({
            "req": "archive_session",
            "id": 1,
            "session_id": "recent_session"
        }))),
        ApiEvent::Ok
    ));
    let ApiEvent::Sessions { sessions } =
        only_reply_event(state.api_request_to_legacy(&json!({"req": "list_sessions", "id": 2})))
    else {
        panic!("expected sessions");
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "old_session");

    assert!(matches!(
        only_reply_event(state.api_request_to_legacy(&json!({
            "req": "restore_session",
            "id": 3,
            "session_id": "recent_session"
        }))),
        ApiEvent::Ok
    ));
    assert!(matches!(
        only_reply_event(state.api_request_to_legacy(&json!({
            "req": "set_retention_policy",
            "id": 4,
            "archive_after_days": 1
        }))),
        ApiEvent::Ok
    ));

    let ApiEvent::Sessions { sessions } = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "list_sessions",
        "id": 5,
        "include_archived": true
    }))) else {
        panic!("expected sessions");
    };
    let old = sessions
        .iter()
        .find(|session| session.session_id == "old_session")
        .expect("old session remains restorable");
    assert!(old.archived);
    assert!(old.archived_at_ms.is_some());
    let recent = sessions
        .iter()
        .find(|session| session.session_id == "recent_session")
        .expect("restored session is listed");
    assert!(!recent.archived);
    assert!(
        old_record.is_file() && home.path.join("sessions/recent_session.json").is_file(),
        "retention hides a session by recording it and never deletes its original"
    );

    let archive = std::fs::metadata(home.path.join("sdk-archive.json")).unwrap();
    assert!(
        horon_agent_platform::fs::is_private_file(&archive),
        "the archive holds the session index and must stay owner-only"
    );
    let home_metadata = std::fs::metadata(&home.path).unwrap();
    assert!(
        horon_agent_platform::fs::is_private_dir(&home_metadata),
        "the state home must stay owner-only"
    );
}

#[test]
fn credential_provisioning_normalizes_gemini_and_rejects_removed_providers() {
    let home = ScopedHoronAgentHome::new("credentials");
    let config = home.path.join("config/horon-agent");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("gemini.env"), "GOOGLE_API_KEY=stale\nKEEP_ME=yes\n").unwrap();
    let mut state = BridgeState::default();

    let outbound = state.api_request_to_legacy(&json!({
        "req": "set_api_key",
        "id": 7,
        "provider": "google-gemini",
        "api_key": "gemini-secret"
    }));
    let [Outbound::Legacy(notify)] = outbound.as_slice() else {
        panic!("credential change should notify the daemon: {outbound:?}");
    };
    assert_eq!(notify["provider"], "gemini-api");
    let legacy_id = notify["id"].as_u64().unwrap();
    let frames = state.legacy_event_to_api(&json!({"type": "ack", "id": legacy_id}));
    assert!(matches!(
        &frames[0].event,
        ApiEvent::CredentialUpdated { provider, configured }
            if provider == "gemini-api" && *configured
    ));
    let gemini = std::fs::read_to_string(config.join("gemini.env")).unwrap();
    assert!(gemini.contains("GEMINI_API_KEY=gemini-secret\n"));
    assert!(gemini.contains("KEEP_ME=yes\n"));
    assert!(!gemini.contains("GOOGLE_API_KEY"));

    // The hosted subscription is gone: its names are unknown providers, so nothing is written.
    for provider in ["horon-agent", "subscription", "horon-agent-subscription"] {
        let event = only_reply_event(state.api_request_to_legacy(&json!({
            "req": "set_api_key",
            "id": 8,
            "provider": provider,
            "api_key": "horon-agent-secret"
        })));
        match event {
            ApiEvent::Error { code, .. } => assert_eq!(code, ErrorCode::InvalidRequest),
            other => panic!("{provider} must be rejected: {other:?}"),
        }
    }
    assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);

    let event = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "set_api_key",
        "id": 9,
        "provider": "gemini",
        "api_key": "line one\nline two"
    })));
    assert!(matches!(
        event,
        ApiEvent::Error {
            code: ErrorCode::InvalidRequest,
            ..
        }
    ));

    let config_metadata = std::fs::metadata(&config).unwrap();
    assert!(
        horon_agent_platform::fs::is_private_dir(&config_metadata),
        "the config directory must stay owner-only"
    );
    let env_metadata = std::fs::metadata(config.join("gemini.env")).unwrap();
    assert!(
        horon_agent_platform::fs::is_private_file(&env_metadata),
        "a key file must stay owner-only"
    );
}

#[cfg(unix)]
#[test]
fn owner_only_writes_refuse_symlink_targets_and_directories() {
    use std::os::unix::fs::symlink;

    let home = ScopedHoronAgentHome::new("credential-symlinks");
    let outside_file = home.path.join("outside.env");
    std::fs::write(&outside_file, "unchanged\n").unwrap();
    let config = home.path.join("config/horon-agent");
    std::fs::create_dir_all(&config).unwrap();
    symlink(&outside_file, config.join("gemini.env")).unwrap();
    let mut state = BridgeState::default();
    let event = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "set_api_key",
        "id": 1,
        "provider": "gemini",
        "api_key": "must-not-land"
    })));
    assert!(matches!(
        event,
        ApiEvent::Error {
            code: ErrorCode::Internal,
            ..
        }
    ));
    assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "unchanged\n");

    std::fs::remove_file(config.join("gemini.env")).unwrap();
    std::fs::remove_dir(&config).unwrap();
    let outside_dir = home.path.join("outside-config");
    std::fs::create_dir_all(&outside_dir).unwrap();
    symlink(&outside_dir, &config).unwrap();
    let event = only_reply_event(BridgeState::default().api_request_to_legacy(&json!({
        "req": "set_api_key",
        "id": 2,
        "provider": "openrouter",
        "api_key": "must-not-land"
    })));
    assert!(matches!(
        event,
        ApiEvent::Error {
            code: ErrorCode::Internal,
            ..
        }
    ));
    assert!(!outside_dir.join("openrouter.env").exists());
}

#[cfg(unix)]
#[test]
fn rooted_file_operations_reject_traversal_and_symlink_escapes_and_bound_results() {
    use std::os::unix::fs::symlink;

    let home = ScopedHoronAgentHome::new("rooted-files");
    let root = home.path.join("project");
    let outside = home.path.join("outside");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("src/unicode.txt"), "éx secret\n").unwrap();
    for index in 0..8 {
        std::fs::write(root.join(format!("src/match-{index}.txt")), "needle\n").unwrap();
    }
    std::fs::write(outside.join("outside-secret.txt"), "outside needle\n").unwrap();
    symlink(&outside, root.join("escape")).unwrap();
    write_session_record(&home.path, "s1", &root);
    let mut state = state_with_session();

    for hostile in ["../outside/outside-secret.txt", "escape/outside-secret.txt"] {
        let event = only_reply_event(state.api_request_to_legacy(&json!({
            "req": "read_file",
            "id": 1,
            "session_id": "s1",
            "path": hostile
        })));
        assert!(matches!(
            event,
            ApiEvent::Error {
                code: ErrorCode::InvalidRequest,
                ..
            }
        ));
    }

    let event = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "read_file",
        "id": 2,
        "session_id": "s1",
        "path": "src/unicode.txt",
        "max_bytes": 2
    })));
    assert!(matches!(
        event,
        ApiEvent::FileContent {
            content,
            truncated: true,
            ..
        } if content == "é"
    ));

    let event = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "find_files",
        "id": 3,
        "session_id": "s1",
        "query": "outside-secret",
        "limit": 1000000
    })));
    assert!(matches!(event, ApiEvent::Files { paths, .. } if paths.is_empty()));

    let event = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "search_text",
        "id": 4,
        "session_id": "s1",
        "query": "needle",
        "limit": 3
    })));
    let ApiEvent::TextMatches { matches, .. } = event else {
        panic!("expected bounded text matches, got {event:?}");
    };
    assert_eq!(matches.len(), 3);
    assert!(matches.iter().all(|found| !found.path.starts_with("escape/")));

    let event = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "file_status",
        "id": 5,
        "session_id": "s1",
        "path": "src/missing.txt"
    })));
    assert!(matches!(
        event,
        ApiEvent::FileStatus {
            exists: false,
            ref kind,
            ..
        } if kind == "missing"
    ));
}

#[path = "translate_tests/text_framing_tests.rs"]
mod text_framing_tests;

#[test]
fn pending_request_gauge_rises_on_a_request_and_falls_on_its_reply() {
    horon_agent_perf_counters::reset();
    let mut state = BridgeState::default();
    assert_eq!(
        horon_agent_perf_counters::snapshot().pending_requests,
        0,
        "a fresh bridge has nothing outstanding"
    );

    state.session_id = Some("gauge-session".to_string());
    let outbound = state.api_request_to_legacy(&json!({"req":"ping","id":7}));
    let legacy_id = outbound
        .iter()
        .find_map(|action| match action {
            Outbound::Legacy(value) => value["id"].as_u64(),
            _ => None,
        })
        .expect("an attached ping is forwarded to the daemon");
    let outstanding = horon_agent_perf_counters::snapshot();
    assert!(
        outstanding.pending_requests >= 1,
        "a forwarded request is outstanding until it is answered"
    );
    // Read by scripts/perf/check_structural.py: the outstanding-request gauge is
    // a bounded counter, not an ever-growing set.
    println!(
        "STRUCTURAL_PERF section=pending pending_requests={} pending_requests_high_water={}",
        outstanding.pending_requests, outstanding.pending_requests_high_water
    );

    state.legacy_event_to_api(&json!({"type":"pong","id":legacy_id}));
    let drained = horon_agent_perf_counters::snapshot();
    println!(
        "STRUCTURAL_PERF section=pending pending_after_reply={} pending_requests_high_water={}",
        drained.pending_requests, drained.pending_requests_high_water
    );
    assert_eq!(
        drained.pending_requests, 0,
        "the daemon reply drains the outstanding request"
    );
}

/// A path the daemon would accept and every tool would then fail on is refused
/// up front, and a directory that exists still reaches the daemon.
#[test]
fn create_session_refuses_a_directory_it_cannot_work_in() {
    let root = std::env::temp_dir().join(format!("harness-create-dir-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("file.txt");
    std::fs::write(&file, "x").unwrap();
    let create = |dir: &Path| {
        BridgeState::default()
            .api_request_to_legacy(&json!({"req": "create_session", "id": 7, "working_dir": dir.to_str().unwrap()}))
    };
    for (dir, why) in [
        (root.join("missing"), "does not exist"),
        (file, "is not a directory"),
        (PathBuf::from("relative/dir"), "must be an absolute path"),
    ] {
        let out = create(&dir);
        let [Outbound::Reply(frame)] = out.as_slice() else {
            panic!("expected one refusal for {dir:?}");
        };
        let frame = serde_json::to_value(frame).unwrap();
        assert_eq!(frame["code"], "invalid_request", "{frame}");
        assert!(frame["message"].as_str().unwrap().contains(why), "{frame}");
    }
    let accepted = create(&root);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(matches!(&accepted[0], Outbound::Legacy(subscribe) if subscribe["type"] == "subscribe"));
}

#[test]
fn unsolicited_history_push_translates_to_history_event() {
    let mut state = state_with_session();
    let frames = state.legacy_event_to_api(&json!({
        "type": "history",
        "id": 0,
        "session_id": "s1",
        "messages": [
            {"role": "user", "content": "keep-1"},
            {"role": "assistant", "content": "keep-2"}
        ],
        "images": []
    }));
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].reply_to, None);
    match &frames[0].event {
        ApiEvent::History {
            session_id, messages, ..
        } => {
            assert_eq!(session_id, "s1");
            let contents: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
            assert_eq!(contents, vec!["keep-1", "keep-2"]);
        }
        other => panic!("expected ApiEvent::History push, got {other:?}"),
    }
}

#[test]
fn one_session_is_described_without_listing_the_others() {
    let home = ScopedHoronAgentHome::new("one-session");
    let mut session = horon_agent_base::session::Session::create_with_id("one".into(), None, Some("Title".into()));
    session.working_dir = Some("/work".into());
    session.save().expect("save the session");
    horon_agent_base::session::settle_derived_files();
    // A listing takes this lock, waits for it and gives up.
    let catalog = std::fs::File::create(home.path.join("sessions/.catalog.lock")).expect("the catalog lock");
    catalog.lock().expect("hold the catalog");

    let metadata = BridgeState::resolve_session_metadata("one").expect("the session's metadata");
    assert_eq!(metadata.working_dir.as_deref(), Some("/work"));
    assert_eq!(metadata.display_title().as_deref(), Some("Title"));
    assert!(BridgeState::resolve_session_metadata("another").is_none());
}

#[test]
fn files_are_found_before_the_first_prompt_and_by_whole_letters() {
    let home = ScopedHoronAgentHome::new("unsaved-files");
    let project = home.path.join("project");
    std::fs::create_dir_all(project.join("Docs")).expect("project folder");
    // `글.md` as macOS programs store it.
    let stored = "Docs/\u{1100}\u{1173}\u{11af}.md";
    std::fs::write(project.join(stored), "needle").expect("a file");

    let mut state = state_with_session();
    state.session_dirs.insert("s1".into(), project.display().to_string());
    let found = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "find_files", "id": 1, "session_id": "s1", "query": "docs/글"
    })));
    assert!(
        matches!(&found, ApiEvent::Files { paths, .. } if paths == &[stored]),
        "{found:?}"
    );
    let read = only_reply_event(state.api_request_to_legacy(&json!({
        "req": "read_file", "id": 2, "session_id": "s1", "path": stored
    })));
    assert!(
        matches!(&read, ApiEvent::FileContent { content, .. } if content == "needle"),
        "{read:?}"
    );
}

#[test]
fn a_compaction_is_told_with_what_it_freed() {
    let said = |event: serde_json::Value| {
        let frames = state_with_session().legacy_event_to_api(&event);
        match frames.into_iter().next().map(|frame| frame.event) {
            Some(ApiEvent::BackgroundOutput { text, .. }) => text,
            other => panic!("expected a notice, got {other:?}"),
        }
    };
    assert_eq!(
        said(json!({"type": "compaction", "trigger": "background", "pre_tokens": 169_500, "post_tokens": 40_000})),
        "Summarized the earlier conversation to make room (about 170k → 40k tokens)"
    );
    assert_eq!(
        said(json!({"type": "compaction", "trigger": "openai_native"})),
        "Summarized the earlier conversation to make room"
    );
    assert_eq!(
        said(json!({"type": "compaction", "trigger": "hard_compact", "pre_tokens": 199_000, "post_tokens": 30_000})),
        "Left out the oldest messages to make room, without a summary (about 199k → 30k tokens)"
    );
}
