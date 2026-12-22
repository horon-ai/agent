//! Local state the event log cannot rebuild must survive a reopen.
//!
//! The selected head, its explicit flag, the external-source receipt and the
//! runtime binding are originals: they are flushed with the file that carries
//! them. The facade cache is derived, so losing it only costs a reconstruction
//! from the event log.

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

/// Another process owns the session, has committed, and has yet to write the
/// caches or is in the middle of its next record.
#[test]
fn a_session_another_process_writes_is_read_from_its_originals() -> Result<()> {
    use std::io::Write as _;
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-owned-elsewhere-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("owned_elsewhere".into(), None, None);
    session.working_dir = Some(home_path.display().to_string());
    session.add_message(Role::User, text("first prompt"));
    session.save()?;
    let (directory, log) = (session_dir(&session)?, session.event_log_path()?);
    drop(session);

    // The lock is taken past this process's registry, as another process does.
    let owner = store::BlockingWriter::lock_for_exchange(
        crate::session::event_store::paths()?,
        store::SessionId::parse("owned_elsewhere")?,
        (Box::new(|_| Ok(())), store::ReadProbe::default()),
    )?;
    std::fs::remove_file(directory.join("checkpoint.json"))?;
    let read = || -> Result<Session> {
        let loaded = Session::load("owned_elsewhere")?;
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].content_preview(), "first prompt");
        let directory = Session::lightweight_working_directory("owned_elsewhere")?;
        assert_eq!(directory, Some(home_path.display().to_string()));
        Ok(loaded)
    };
    read().context("caches not written yet")?;

    std::fs::OpenOptions::new()
        .append(true)
        .open(&log)?
        .write_all(b"{\"schema_version\":")?;
    let written = std::fs::read(&log)?;
    let mut loaded = read().context("in the middle of a record")?;

    // What was read is not a licence to write.
    loaded.add_message(Role::User, text("not mine"));
    assert!(loaded.save().is_err());
    assert_eq!(std::fs::read(&log)?, written);
    drop(owner);
    Ok(())
}

#[test]
fn local_head_and_runtime_survive_reopen() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-local-state-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);

    // Given a committed session that then records a working directory and an
    // explicit head selection.
    let mut session = Session::create_with_id("local_state".into(), None, None);
    session.add_message(Role::User, text("first prompt"));
    session.save()?;
    let working_dir = std::env::current_dir()?.canonicalize()?.display().to_string();
    session.working_dir = Some(working_dir.clone());
    session.add_message(Role::User, text("second prompt"));
    session.event_state.explicit_head = true;
    session.save()?;
    let head = session.event_state.head.clone().context("head missing")?;
    let directory = session_dir(&session)?;

    // Then each local original exists on disk before the reopen.
    for name in ["local-head.json", "local-head-explicit.json", "local-runtime.json"] {
        assert!(directory.join(name).is_file(), "{name} must be published");
    }
    assert_eq!(
        serde_json::from_slice::<store::EventId>(&std::fs::read(directory.join("local-head.json"))?)?,
        head
    );
    assert!(serde_json::from_slice::<bool>(&std::fs::read(
        directory.join("local-head-explicit.json")
    )?)?);
    drop(session);

    // When the session is reopened from its originals.
    let reopened = Session::load("local_state")?;
    // Then the selected head, its intent and the runtime binding are unchanged.
    assert_eq!(reopened.event_state.head.as_ref(), Some(&head));
    assert!(reopened.event_state.explicit_head);
    assert_eq!(reopened.working_dir.as_deref(), Some(working_dir.as_str()));
    assert_eq!(reopened.history_messages()?.len(), 2);
    drop(reopened);

    // Given a legacy snapshot outside the store that names an external source.
    let snapshot = home_path.join("external_snapshot.json");
    let mut source = Session::create_with_id("external_source".into(), None, None);
    source.add_message(Role::User, text("snapshot body"));
    std::fs::write(&snapshot, serde_json::to_vec(&source)?)?;
    let mut loaded = Session::load_from_path(&snapshot)?;
    let recorded = loaded.event_state.external_source.clone().context("external source")?;
    // When it is saved, the receipt for that source is published beside the log.
    loaded.save()?;
    let receipt = session_dir(&loaded)?.join("local-explicit-source.json");
    assert!(receipt.is_file(), "the external-source receipt must be published");
    drop(loaded);

    // Then a reopen restores the same receipt instead of forgetting the source.
    let reopened = Session::load("external_source")?;
    assert_eq!(reopened.event_state.external_source, Some(recorded));
    assert_eq!(reopened.history_messages()?.len(), 1);
    Ok(())
}

#[test]
fn facade_cache_loss_rebuilds() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-facade-loss-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);

    // Given a saved session whose derived facade cache carries its auxiliary state.
    let mut session = Session::create_with_id("facade_loss".into(), None, None);
    session.is_debug = true;
    session.add_message(Role::User, text("cached body"));
    session.save()?;
    let directory = session_dir(&session)?;
    let cache = directory.join("facade-cache.json");
    drop(session);
    assert!(cache.is_file(), "a closing session must publish its facade cache");

    // When the derived file is lost and then left truncated by a crash.
    for damage in ["lost", "truncated"] {
        match damage {
            "lost" => std::fs::remove_file(&cache)?,
            _ => std::fs::write(&cache, b"")?,
        }
        // Then the session is reconstructed from the originals instead of failing.
        let restored = Session::load("facade_loss")?;
        assert_eq!(restored.history_messages()?.len(), 1);
        assert_eq!(
            restored.auxiliary_value().get("is_debug"),
            Some(&serde_json::json!(true)),
            "the auxiliary state must come back from the event log"
        );
        // And the load republishes the cache it could not use.
        assert!(cache.is_file(), "the facade cache must be rebuilt on load");
        assert!(
            std::fs::metadata(&cache)?.len() > 0,
            "the rebuilt facade cache must not be empty"
        );
    }
    Ok(())
}

#[test]
fn a_save_answered_ahead_is_readable_at_once_and_confirmed_on_request() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-save-ahead-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("save_ahead".into(), None, None);

    // The first save also publishes who runs the session, so it waits.
    session.add_message(Role::User, text("first prompt"));
    session.save_ahead()?;
    assert!(!session.event_state.unconfirmed);

    session.add_message(Role::User, text("second prompt"));
    session.save_ahead()?;
    assert!(
        session.event_state.unconfirmed,
        "a save that only extends the log does not wait"
    );
    assert!(std::fs::read_to_string(session.event_log_path()?)?.contains("second prompt"));
    session.confirm_saves()?;
    assert!(!session.event_state.unconfirmed);

    // A save that waits confirms the ones before it as well.
    session.add_message(Role::User, text("third prompt"));
    session.save_ahead()?;
    session.add_message(Role::User, text("fourth prompt"));
    session.save()?;
    assert!(!session.event_state.unconfirmed);
    drop(session);
    assert_eq!(Session::load("save_ahead")?.history_messages()?.len(), 4);
    Ok(())
}

#[test]
fn a_binding_stated_by_a_row_is_published_after_the_row() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-expected-row-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    for (id, landed) in [("row_landed", true), ("row_lost", false)] {
        let mut session = Session::create_with_id(id.into(), None, None);
        let binding = session.next_journal_binding()?;
        let landing = RowLanding::default();
        session.expect_journal_binding(binding.clone(), landing.clone());
        session.add_message(Role::User, text("prompt"));
        // The save does not wait for the row, and the file does not precede it.
        session.save_ahead()?;
        let mirror = session_dir(&session)?.join("local-runtime.json");
        assert!(!mirror.exists(), "{id}");
        landing.settle(landed);
        session.confirm_saves()?;
        let published: serde_json::Value = serde_json::from_slice(&std::fs::read(&mirror)?)?;
        assert_eq!(published["rev"], binding.rev, "{id}");
    }
    Ok(())
}
