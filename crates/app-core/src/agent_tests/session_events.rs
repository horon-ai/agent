use super::*;

struct Restore(Option<std::ffi::OsString>);

impl Drop for Restore {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

/// `/memory off` and `/memory backend` say "this session", which a restart of
/// the server or another client opening the session does not end.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn the_memory_choice_of_a_session_outlives_its_agent() {
    use crate::config::MemoryBackendKind::{Local, Off, Wiki};
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    std::fs::write(home.path().join("config.toml"), "[memory]\nbackend = \"wiki\"\n").unwrap();
    crate::config::Config::invalidate_cache();
    let new_agent = || Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let mut agent = new_agent();
    let text = "hi".to_string();
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text,
            cache_control: None,
        }],
    );
    let id = agent.session_id().to_string();
    for (command, expected) in [
        ("off", Off),
        ("on", Wiki),
        ("backend local", Local),
        ("off", Off),
        ("on", Local),
    ] {
        let args: Vec<String> = command.split(' ').map(str::to_string).collect();
        agent.handle_memory_command(&args).await.unwrap();
        assert_eq!(agent.effective_memory_backend(), expected, "{command}");
        drop(agent);
        let stored = Session::load(&id).unwrap();
        let restarted = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None);
        let after = "after a restart";
        assert_eq!(restarted.effective_memory_backend(), expected, "{command} {after}");
        drop(restarted);
        agent = new_agent();
        agent.restore_session(&id).unwrap();
        let after = "in another client";
        assert_eq!(agent.effective_memory_backend(), expected, "{command} {after}");
    }
    // The choice is the session's own.
    assert_eq!(new_agent().effective_memory_backend(), Wiki);
}

/// The policy of a session lives in the server; the session itself brings it back.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn the_trim_of_a_session_outlives_the_server_and_goes_with_a_fork() {
    use crate::agent::tool_result_trim::{clear_policy, policy_for};
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let id = agent.session_id().to_string();
    let text = "hi".to_string();
    let hi = ContentBlock::Text {
        text,
        cache_control: None,
    };
    agent.add_message(Role::User, vec![hi]);
    let limit = |id: &str| policy_for(id).map(|policy| policy.max_chars);
    let reopen = || {
        clear_policy(&id);
        let stored = Session::load(&id).unwrap();
        Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None)
    };
    agent.trim_command(&["apply".to_string(), "900".to_string()]).unwrap();
    drop(agent);
    let mut agent = reopen();
    assert_eq!(limit(&id), Some(900));
    let mut child = Session::create(None, None);
    child.inherit_choices(&agent.session);
    assert_eq!(child.trim_chars, Some(900));

    agent.trim_command(&["off".to_string()]).unwrap();
    drop(agent);
    drop(reopen());
    assert_eq!(limit(&id), None);
}

#[tokio::test]
async fn renderer_rewind_undo_and_restart_keep_original_events() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let text = |value: &str| {
        vec![ContentBlock::Text {
            text: value.into(),
            cache_control: None,
        }]
    };
    agent.add_message(Role::User, text("question one"));
    agent.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "rewind-tool".into(),
            name: "read".into(),
            input: serde_json::json!({}),
            thought_signature: None,
        }],
    );
    agent.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "rewind-tool".into(),
            content: "original tool result".into(),
            is_error: None,
            verdict: None,
        }],
    );
    agent.add_message(Role::Assistant, text("answer one"));
    agent.add_message(Role::User, text("question two"));
    agent.add_message(Role::Assistant, text("answer two"));
    agent.session.save().unwrap();
    let original = std::fs::read(agent.session.event_log_path().unwrap()).unwrap();
    assert_eq!(agent.rewind_to_message(3).unwrap(), 1);
    assert_eq!(agent.last_message_text(), Some("question two"));
    assert_eq!(agent.undo_rewind().unwrap(), 1);
    assert_eq!(agent.last_message_text(), Some("answer two"));
    assert_eq!(agent.rewind_to_message(1).unwrap(), 3);
    assert_eq!(agent.last_message_text(), Some("question one"));
    let restarted = Session::load(agent.session_id()).unwrap();
    assert_eq!(restarted.rewind_target_count(), 1);
    assert!(
        std::fs::read(restarted.event_log_path().unwrap())
            .unwrap()
            .starts_with(&original)
    );
}

/// A live turn must finish even when the ambient runner records a resume
/// marker and the phone reads status while the turn is running.
///
/// This is the harness-level shape of the QA defect: a turn parked on an
/// approval keeps its session facade open, the runner appends a
/// `resume_key` marker through the real writer, the status path reads the
/// session (`Session::load_startup_stub`, what the daemon answers
/// `agent.session.status` with), and the turn then writes its final answer.
///
/// Before the fix the final write returned
/// `SourceConflict: session originals changed since this facade was loaded`
/// and the answer the model had already produced was dropped. The assertions
/// are on that outcome, not on the marker's bookkeeping.
#[tokio::test]
async fn a_live_turn_keeps_its_answer_across_a_resume_marker_and_status_reads() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let text = |s: &str| {
        vec![ContentBlock::Text {
            text: s.into(),
            cache_control: None,
        }]
    };

    let mut session = Session::create_with_id("live_turn_marker".into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("test".into());
    session.route_api_method = Some("openai-api".into());
    session.add_message(Role::User, text("do the long job"));
    session.save().unwrap();
    let mut agent = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), session, None);
    let start = agent.message_count();

    // The phone polls status while the turn runs. Each read is a fresh facade
    // over the same originals and must leave the live turn's facade alone.
    for _ in 0..3 {
        let stub = Session::load_startup_stub(agent.session_id()).unwrap();
        assert_eq!(stub.id, agent.session.id);
        let _ = Session::load(agent.session_id()).unwrap();
    }

    // The ambient runner records that it created a resume turn for the approval.
    Session::append_resume_key(agent.session_id(), "req_live_turn").unwrap();

    // The turn writes its answer through the facade it began with.
    agent.add_message(Role::Assistant, text("RESULT approved"));
    agent
        .session
        .save()
        .expect("the live turn's own write must not be refused");

    assert_eq!(
        agent.latest_assistant_text_after(start).as_deref(),
        Some("RESULT approved"),
        "the answer the model produced must survive the marker and the status reads"
    );
    let persisted = Session::load(agent.session_id()).unwrap();
    assert_eq!(
        persisted.history_messages().unwrap().last().unwrap().content_preview(),
        "RESULT approved"
    );
    assert!(
        Session::journal_has_resume_key(agent.session_id(), "req_live_turn").unwrap(),
        "the runner's record must survive the turn's write"
    );

    match previous {
        Some(home) => crate::env::set_var("HORON_HOME", home),
        None => crate::env::remove_var("HORON_HOME"),
    }
    crate::config::Config::invalidate_cache();
}
