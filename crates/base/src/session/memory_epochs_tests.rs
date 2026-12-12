use super::super::{MemoryOffRange, Session, WorkingDirEpoch};
use crate::message::{ContentBlock, Role};
use crate::session::tests::{EnvVarGuard, lock_env};
use anyhow::Result;

fn add_user_message(session: &mut Session, text: &str) {
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
    );
}

#[test]
fn off_spans_exclude_their_positions_and_stay_ordered() {
    let mut session = Session::create(None, None);
    for text in ["one", "two", "three", "four", "five"] {
        add_user_message(&mut session, text);
    }

    session.record_memory_off(1);
    session.record_memory_off(2);
    assert_eq!(
        session.memory_off_ranges(),
        &[MemoryOffRange {
            start_position: 1,
            end_position: None,
        }],
        "an already open span is not opened again"
    );
    assert!(session.memory_on_at(0));
    assert!(!session.memory_on_at(1));
    assert!(!session.memory_on_at(42), "an open span excludes everything after it");

    session.record_memory_on(3);
    session.record_memory_on(4);
    assert_eq!(
        session.memory_off_ranges()[0],
        MemoryOffRange {
            start_position: 1,
            end_position: Some(3),
        }
    );
    assert!(session.memory_on_at(3));
    assert!(!session.memory_on_at(2));

    session.record_memory_off(4);
    session.record_memory_off(3);
    assert_eq!(session.memory_off_ranges().len(), 2);
    assert_eq!(
        session.memory_off_ranges()[1].start_position,
        4,
        "positions never move back"
    );
}

#[test]
fn working_dir_epochs_cover_the_tail_and_fall_back_for_old_sessions() {
    let mut session = Session::create(None, None);
    session.working_dir = Some("/project".to_string());
    assert_eq!(
        session.working_dir_at(0),
        Some("/project"),
        "a session without epochs answers with its current directory"
    );

    session.record_working_dir_epoch(0, "/one");
    session.record_working_dir_epoch(2, "/one");
    session.record_working_dir_epoch(2, "/two");
    session.record_working_dir_epoch(6, "  ");
    assert_eq!(
        session.working_dir_epochs(),
        &[
            WorkingDirEpoch {
                dir: "/one".to_string(),
                start_position: 0,
            },
            WorkingDirEpoch {
                dir: "/two".to_string(),
                start_position: 2,
            },
        ],
        "a repeated directory adds no epoch and a blank directory is ignored"
    );
    assert_eq!(session.working_dir_at(1), Some("/one"));
    assert_eq!(session.working_dir_at(2), Some("/two"));
    assert_eq!(session.working_dir_at(99), Some("/two"));

    session.record_memory_epoch(7, false, None);
    session.record_memory_epoch(8, true, Some("/three"));
    assert_eq!(session.working_dir_at(8), Some("/three"));
    assert_eq!(session.memory_off_ranges().last().unwrap().end_position, Some(8));
}

#[test]
fn epochs_persist_with_the_session_and_report_unsaved_edits() -> Result<()> {
    let _env_lock = lock_env();
    let temp_home = tempfile::Builder::new()
        .prefix("horon-agent-memory-epochs-")
        .tempdir()
        .map_err(|e| anyhow::anyhow!(e))?;
    let _home = EnvVarGuard::set("HORON_HOME", temp_home.path().as_os_str());

    let session_id = "session_memory_epochs_roundtrip";
    let mut session = Session::create_with_id(session_id.to_string(), None, None);
    add_user_message(&mut session, "first");
    session.record_working_dir_epoch(0, "/one");
    session.record_memory_off(0);
    session.save()?;
    assert!(session.memory_epochs_saved());
    add_user_message(&mut session, "second while memory is off");
    session.record_memory_on(2);
    session.record_working_dir_epoch(2, "/two");
    assert!(
        !session.memory_epochs_saved(),
        "a transition recorded after the last save is not durable yet"
    );

    session.save()?;
    assert!(session.memory_epochs_saved());
    let loaded = Session::load(session_id)?;
    assert_eq!(
        loaded.memory_off_ranges(),
        &[MemoryOffRange {
            start_position: 0,
            end_position: Some(2),
        }]
    );
    assert_eq!(
        loaded.working_dir_epochs(),
        &[
            WorkingDirEpoch {
                dir: "/one".to_string(),
                start_position: 0,
            },
            WorkingDirEpoch {
                dir: "/two".to_string(),
                start_position: 2,
            },
        ]
    );
    assert!(loaded.memory_epochs_saved());
    assert!(!loaded.memory_on_at(1));
    assert!(loaded.memory_on_at(2));
    assert_eq!(loaded.working_dir_at(1), Some("/one"));
    assert_eq!(loaded.working_dir_at(2), Some("/two"));
    Ok(())
}

#[test]
fn old_session_json_reads_empty_epochs_and_empty_lists_are_omitted() {
    use serde_json::json;

    let session = Session::create(None, None);
    let mut value = serde_json::to_value(&session).expect("session json");
    let object = value.as_object_mut().expect("session object");
    assert!(!object.contains_key("memory_off_ranges"));
    assert!(!object.contains_key("working_dir_epochs"));
    // A full-session file carries the identity and messages the event loader
    // adds to the metadata it serializes; an older file simply has no epochs.
    object.insert("id".into(), json!(session.id));
    object.insert("created_at".into(), json!(session.created_at));
    object.insert("messages".into(), json!([]));

    let decoded: Session = serde_json::from_value(value).expect("old session json decodes");
    assert!(decoded.memory_off_ranges().is_empty());
    assert!(decoded.working_dir_epochs().is_empty());
    assert_eq!(
        decoded.working_dir_at(0),
        decoded.working_dir.as_deref(),
        "a session without epochs answers with its current directory"
    );
}
