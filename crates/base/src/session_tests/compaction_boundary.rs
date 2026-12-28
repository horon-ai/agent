//! A compaction the store refuses as a boundary must not block the session.
//!
//! Tool result aging revises old messages and the next compaction usually
//! covers them, which the store refuses as a covered message revised outside
//! the covered prefix. The compaction record is derived and can be rebuilt; the
//! messages are originals. Every save must still commit the messages.

use super::tests::cases::canonical_tempdir;
use super::*;
use anyhow::Result;

fn text(value: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: value.into(),
        cache_control: None,
    }]
}

fn summary(compacted_count: usize) -> StoredCompactionState {
    StoredCompactionState {
        summary_text: "earlier work summarized".into(),
        openai_encrypted_content: None,
        native_window: Vec::new(),
        native_route: None,
        covers_up_to_turn: compacted_count,
        original_turn_count: compacted_count + 2,
        compacted_count,
        structured: None,
    }
}

#[test]
fn a_compaction_over_a_message_revised_later_still_lets_every_save_commit() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-compaction-boundary-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("aged_then_compacted".into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("test-model".into());
    session.route_api_method = Some("openai-api".into());
    session.add_message(Role::User, text("old question"));
    session.add_message(Role::Assistant, text("old answer with a long tool output"));
    session.add_message(Role::User, text("next question"));
    session.add_message(Role::Assistant, text("next answer"));
    session.save()?;

    // Aging condenses an old message after later ones were appended.
    let mut aged = session.active_context()[1].clone();
    aged.content = text("old answer, condensed");
    session.revise_message(aged)?;
    session.save()?;

    // The compaction covers the revised message and ends before the revision.
    session.compaction = Some(summary(2));
    session.save()?;
    session.add_message(Role::User, text("after the compaction"));
    session.save()?;

    let loaded = Session::load(&session.id)?;
    let history: Vec<String> = loaded
        .history_messages()?
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        history,
        vec![
            "old question",
            "old answer, condensed",
            "next question",
            "next answer",
            "after the compaction",
        ],
        "every message and the revision stay durable"
    );
    Ok(())
}

#[test]
fn a_second_summary_of_the_same_messages_still_lets_every_save_commit() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-compaction-again-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("summarized_twice".into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("test-model".into());
    session.route_api_method = Some("openai-api".into());
    for message in ["one", "two", "three", "four"] {
        session.add_message(Role::User, text(message));
    }
    session.save()?;
    session.compaction = Some(summary(2));
    session.save()?;

    // A model that still refuses the prompt gets a shorter summary of the same
    // messages, or of fewer of them.
    for (covered, message) in [(2, "five"), (1, "six")] {
        session.compaction = Some(StoredCompactionState {
            summary_text: format!("shorter, before {message}"),
            ..summary(covered)
        });
        session.add_message(Role::User, text(message));
        session.save()?;
    }

    let loaded = Session::load(&session.id)?;
    let history: Vec<String> = loaded.history_messages()?.iter().map(|m| m.content_preview()).collect();
    assert_eq!(history, ["one", "two", "three", "four", "five", "six"]);
    assert!(
        loaded
            .compaction
            .as_ref()
            .is_some_and(StoredCompactionState::has_summary)
    );
    Ok(())
}

#[test]
fn a_compacted_session_keeps_every_message_on_the_way_to_another_machine_and_back() -> Result<()> {
    let _lock = tests::lock_env();
    let (_here_dir, here) = canonical_tempdir("horon-agent-transfer-here-")?;
    let (_far_dir, far) = canonical_tempdir("horon-agent-transfer-far-")?;
    let travel = |session: &Session| -> Result<Session> {
        Ok(serde_json::from_slice(&serde_json::to_vec(
            &session.history_snapshot()?,
        )?)?)
    };
    let contents = |session: &Session| -> Result<Vec<String>> {
        Ok(session
            .history_messages()?
            .iter()
            .map(|m| m.content_preview())
            .collect())
    };
    let id = "there_and_back";

    let home = tests::EnvVarGuard::set("HORON_HOME", &here);
    let mut session = Session::create_with_id(id.into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("test-model".into());
    session.route_api_method = Some("openai-api".into());
    for message in ["one", "two", "three", "four"] {
        session.add_message(Role::User, text(message));
    }
    session.save()?;
    session.compaction = Some(summary(2));
    session.save()?;
    drop(session);
    let log = std::fs::read(Session::load(id)?.event_log_path()?)?;
    let mut moved = travel(&Session::load(id)?)?;
    drop(home);

    let home = tests::EnvVarGuard::set("HORON_HOME", far.join("not-there-yet"));
    moved.save_arrival()?;
    drop(moved);
    let mut session = Session::load(id)?;
    assert_eq!(contents(&session)?, ["one", "two", "three", "four"]);
    assert_eq!(
        session.active_context().len(),
        2,
        "the summary still stands for the first two"
    );
    session.add_message(Role::User, text("five, far away"));
    session.save()?;
    let mut back = travel(&session)?;
    drop(session);
    drop(home);

    let _home = tests::EnvVarGuard::set("HORON_HOME", &here);
    back.save_arrival()?;
    drop(back);
    let session = Session::load(id)?;
    assert_eq!(contents(&session)?, ["one", "two", "three", "four", "five, far away"]);
    assert_eq!(session.active_context().len(), 3);
    assert!(
        std::fs::read(session.event_log_path()?)?.starts_with(&log),
        "the log here only grows"
    );
    Ok(())
}
