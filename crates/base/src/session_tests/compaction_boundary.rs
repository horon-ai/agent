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
