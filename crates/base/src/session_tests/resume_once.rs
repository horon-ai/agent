//! A process that resumes a session, runs one turn and ends reads the stored
//! log once and publishes nothing its own commit makes stale.

use super::*;
use anyhow::{Context, Result};
use horon_agent_session_store as store;

fn text(value: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: value.into(),
        cache_control: None,
    }]
}

fn previews(session: &Session) -> Vec<String> {
    session
        .messages
        .iter()
        .map(|message| message.content_preview())
        .collect()
}

/// Let go of a session whose writer has nothing left to write.
fn close(session: Session) {
    crate::session::settle_derived_files();
    drop(session);
}

/// A stored session with `messages`, whose derived files are due.
fn stored(id: &str, messages: &[&str]) -> Result<(store::SessionPaths, store::SessionId, std::path::PathBuf)> {
    let mut session = Session::create_with_id(id.into(), None, None);
    for message in messages {
        session.add_message(Role::User, text(message));
        session.save()?;
    }
    let log = session.event_log_path()?;
    close(session);
    let directory = log.parent().context("session directory missing")?;
    for derived in ["checkpoint.json", "summary.json", "facade-cache.json"] {
        match std::fs::remove_file(directory.join(derived)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok((crate::session::event_store::paths()?, store::SessionId::parse(id)?, log))
}

#[test]
fn a_run_that_resumes_the_newest_session_leaves_its_caches_to_others() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-resume-once-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let (_, older, older_log) = stored("resume_once_older", &["elsewhere"])?;
    let (paths, id, log) = stored("resume_once_newest", &["first", "second"])?;
    let checkpoint = log.with_file_name("checkpoint.json");

    let rows = store::catalog::list_to_resume(&paths, store::ReadProbe::default())?.rows;
    let listed = |id: &store::SessionId| rows.iter().any(|row| row.session_id == *id);
    assert!(listed(&id) && listed(&older));
    assert!(older_log.with_file_name("checkpoint.json").exists());
    assert!(!checkpoint.exists());

    store::resume_once::name(&id);
    let mut resumed = Session::load(id.as_str())?;
    assert_eq!(previews(&resumed), ["first", "second"]);
    assert!(!checkpoint.exists());
    resumed.add_message(Role::Assistant, text("third"));
    resumed.save()?;
    close(resumed);

    // Everyone else still finds the session whole, and repairs what is due.
    let later = Session::load(id.as_str())?;
    assert_eq!(previews(&later), ["first", "second", "third"]);
    assert!(checkpoint.exists());
    Ok(())
}

#[test]
fn a_log_that_changed_after_it_was_read_is_read_again() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-resume-reread-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let (paths, id, log) = stored("resume_reread", &["first"])?;
    let shorter = std::fs::read(&log)?;
    let mut writer = Session::load(id.as_str())?;
    writer.add_message(Role::User, text("second"));
    writer.save()?;
    close(writer);

    store::catalog::list_to_resume(&paths, store::ReadProbe::default())?;
    store::resume_once::name(&id);
    std::fs::write(&log, &shorter)?;
    let mut resumed = Session::load(id.as_str())?;
    assert_eq!(previews(&resumed), ["first"]);
    resumed.add_message(Role::User, text("other"));
    resumed.save()?;
    close(resumed);
    assert_eq!(previews(&Session::load(id.as_str())?), ["first", "other"]);
    Ok(())
}

#[test]
fn a_resumed_log_that_a_crash_cut_goes_through_recovery() -> Result<()> {
    use std::io::Write as _;
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-resume-torn-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let (paths, id, log) = stored("resume_torn", &["first"])?;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log)?
        .write_all(b"{\"schema_version\":")?;

    store::catalog::list_to_resume(&paths, store::ReadProbe::default())?;
    store::resume_once::name(&id);
    assert_eq!(previews(&Session::load(id.as_str())?), ["first"]);
    assert!(std::fs::read(&log)?.ends_with(b"\n"));
    Ok(())
}

#[test]
fn counting_the_history_reads_no_log() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = cases::canonical_tempdir("horon-agent-count-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let (_, id, log) = stored("count_history", &["first", "second"])?;
    let session = Session::load(id.as_str())?;
    assert_eq!(session.history_messages()?.len(), 2);
    std::fs::remove_file(log)?;
    assert_eq!(session.history_message_count()?, 2);
    Ok(())
}
