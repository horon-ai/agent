//! The derived cache a one-shot run leaves behind is rebuilt by the next reader.
//!
//! The final commit of `horon-agent run` still writes its originals and its
//! runtime binding; only the derived checkpoint and catalog row are left. The
//! selected head needs no file of its own: a session that never had an explicit
//! selection resolves the head from the log. Every reader validates the cache
//! against the log's stamp, so the untouched cache is refused and rebuilt
//! instead of being served stale.

use super::*;
use anyhow::{Context, Result};
use horon_agent_session_store as store;

fn text(value: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: value.into(),
        cache_control: None,
    }]
}

fn session_dir(session: &Session) -> Result<std::path::PathBuf> {
    session
        .event_log_path()?
        .parent()
        .map(std::path::Path::to_path_buf)
        .context("session directory missing")
}

fn checkpoint_stamp(directory: &std::path::Path) -> Result<Vec<u8>> {
    let mut token = std::fs::read(directory.join("checkpoint.json"))?;
    let stamp = horon_agent_platform::fs::file_stamp(&std::fs::metadata(directory.join("checkpoint.json"))?);
    token.extend_from_slice(&stamp.inode.to_le_bytes());
    Ok(token)
}

fn log_len(session: &Session) -> Result<u64> {
    Ok(std::fs::metadata(session.event_log_path()?)?.len())
}

#[test]
fn final_commit_leaves_its_cache_to_the_next_reader() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-final-cache-skip-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);

    // Given a one-shot session whose first commit paid for the derived cache.
    let mut session = Session::create_with_id("final_cache_skip".into(), None, None);
    session.set_defer_final_cache(true);
    session.add_message(Role::User, text("first prompt"));
    session.save()?;
    let directory = session_dir(&session)?;
    let published = checkpoint_stamp(&directory)?;

    // When the final answer is committed with the mark set.
    session.add_message(Role::Assistant, text("the answer"));
    session.mark_final_commit();
    session.save()?;
    // Then the originals grew but the derived checkpoint did not move.
    assert!(log_len(&session)? > 0, "the commit must still append originals");
    assert_eq!(
        checkpoint_stamp(&directory)?,
        published,
        "the final commit must not rebuild the derived cache"
    );
    // The head the commit selected is the newest original. A session that never
    // had an explicit head keeps no `local-head.json`: every reader resolves the
    // implicit head from the log, so the file would cost a flush and be ignored.
    let head = session.event_state.head.clone().context("head missing")?;
    let id = store::SessionId::parse("final_cache_skip")?;
    let paths = store_paths()?;
    assert!(
        !directory.join("local-head.json").exists(),
        "an implicit selection publishes no head file"
    );
    drop(session);

    // When the next reader opens it, the stale checkpoint is refused by its
    // stamp and rebuilt from the originals.
    let reopened = Session::load("final_cache_skip")?;
    // Then it sees the newest message and resolves the same head from the log.
    assert_eq!(reopened.history_messages()?.len(), 2);
    assert_eq!(reopened.event_state.head.as_ref(), Some(&head));
    assert_ne!(
        checkpoint_stamp(&session_dir(&reopened)?)?,
        published,
        "the reader must republish the checkpoint it could not trust"
    );
    // And the listing reports the same session from the rebuilt row.
    let row = store::catalog::row(&paths, &id, store::ReadProbe::default())?;
    assert_eq!(row.session_id, id);
    Ok(())
}
