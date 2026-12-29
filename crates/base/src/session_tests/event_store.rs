use super::tests::cases::canonical_tempdir;
use super::*;
use anyhow::Result;

fn text(value: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: value.into(),
        cache_control: None,
    }]
}

#[test]
fn task7_new_session_saves_beside_unreceipted_legacy_database() -> Result<()> {
    use horon_agent_session_store as store;
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-unreceipted-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    // The operator's real HOME still carries the legacy catalog database without an
    // offline completion receipt. A brand-new session's own event log consumes no
    // catalog metadata, so that HOME-wide gate must not block saving or loading it.
    std::fs::write(home_path.join("session-metadata-v1.sqlite3"), b"legacy")?;

    let mut session = Session::create_with_id("db_blocked_home".into(), None, None);
    session.add_message(Role::User, text("first"));
    session.save()?;
    let prefix = std::fs::read(session.event_log_path()?)?;
    session.add_message(Role::Assistant, text("second"));
    session.save()?;
    let restored = Session::load(&session.id)?;
    let history = restored.history_messages()?;
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].content_preview(), "first");
    assert_eq!(history[1].content_preview(), "second");
    assert!(std::fs::read(session.event_log_path()?)?.starts_with(&prefix));

    // The catalog gate is unchanged: DB-derived metadata still needs its receipt.
    let paths = store::SessionPaths::new(home_path.join("sessions"));
    assert_eq!(
        store::legacy::require_index_migration(&paths).unwrap_err().code,
        store::StoreErrorCode::MigrationRequired
    );

    // T7-P3 stays binding: a same-ID legacy snapshot beside canonical events is
    // still refused instead of being admitted as a receipt-free replica.
    std::fs::write(
        home_path.join(format!("sessions/{}.json", session.id)),
        serde_json::to_vec(&session)?,
    )?;
    let refused = Session::load(&session.id).unwrap_err();
    assert_eq!(
        refused.downcast_ref::<store::StoreError>().map(|error| error.code),
        Some(store::StoreErrorCode::MigrationRequired)
    );
    Ok(())
}

#[test]
fn task7_incomplete_first_file_migration_resumes_on_load_and_restart() -> Result<()> {
    use horon_agent_session_store as store;
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-first-file-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut legacy = Session::create_with_id("task7_first_file".into(), None, None);
    legacy.add_message(Role::User, text("preserved first file"));
    legacy.status = SessionStatus::Closed;
    legacy.last_pid = None;
    let original = serde_json::to_vec(&legacy)?;
    let root = home_path.join("sessions");
    crate::storage::create_store_dir(&root, false)?;
    let original_path = root.join("task7_first_file.json");
    std::fs::write(&original_path, &original)?;
    let paths = store::SessionPaths::new(root);
    let id = store::SessionId::parse("task7_first_file")?;
    let source = store::legacy::LegacySource::new(&home_path, id.clone())?;
    let interrupted = source
        .migrate_for_runtime_with_hook(
            &paths,
            Box::new(|point| {
                if point == store::legacy::MigrationPoint::RuntimeSourcesPublished {
                    Err(std::io::Error::other("first file publication interrupted"))
                } else {
                    Ok(())
                }
            }),
        )
        .unwrap_err();
    assert_eq!(interrupted.code, store::StoreErrorCode::Io);
    let prefix = std::fs::read(paths.events_log(&id)?)?;

    let mut loaded = Session::load(id.as_str())?;
    assert_eq!(loaded.history_messages()?.len(), 1);
    assert!(!paths.session_dir(&id)?.join(".legacy-first-file.json").exists());
    loaded.save()?;
    drop(loaded);
    let restarted = Session::load(id.as_str())?;

    assert_eq!(
        restarted.history_messages()?[0].content_preview(),
        "preserved first file"
    );
    assert_eq!(std::fs::read(original_path)?, original);
    assert!(std::fs::read(paths.events_log(&id)?)?.starts_with(&prefix));
    for suffix in ["", "-wal", "-shm"] {
        assert!(!home_path.join(format!("session-metadata-v1.sqlite3{suffix}")).exists());
    }
    Ok(())
}

#[test]
fn append_restart_keeps_original_prefix_and_never_creates_legacy_authority() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-append-restart-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("event_restart".into(), None, None);
    session.add_message(Role::User, text("first"));
    session.save()?;
    let path = session.event_log_path()?;
    let prefix = std::fs::read(&path)?;
    assert!(!session_path(&session.id)?.exists());
    assert!(!session_journal_path(&session.id)?.exists());
    session.add_message(Role::Assistant, text("second"));
    session.save()?;
    assert!(std::fs::read(&path)?.starts_with(&prefix));
    let restarted = Session::load(&session.id)?;
    let history = restarted.history_messages()?;
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].content_preview(), "first");
    assert_eq!(history[1].content_preview(), "second");
    assert_eq!(restarted.display_title(), Some("first"));
    Ok(())
}

#[test]
fn startup_and_remote_stubs_preserve_existing_history_on_save() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-startup-stub-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut original = Session::create_with_id("stub_preserved".into(), None, None);
    original.add_message(Role::User, text("never erase"));
    original.save()?;
    let prefix = std::fs::read(original.event_log_path()?)?;
    let mut stub = Session::load_startup_stub(&original.id)?;
    assert!(stub.active_context().is_empty());
    stub.rename_title(Some("renamed".into()));
    stub.save()?;
    let mut remote = Session::load_for_remote_startup(&original.id)?;
    remote.strip_transcript_for_remote_client();
    remote.status = SessionStatus::Reloaded;
    remote.save()?;
    let restored = Session::load(&original.id)?;
    assert_eq!(restored.history_messages()?[0].content_preview(), "never erase");
    assert_eq!(restored.display_title(), Some("renamed"));
    assert!(std::fs::read(original.event_log_path()?)?.starts_with(&prefix));
    Ok(())
}

#[test]
fn stale_facade_cannot_acknowledge_overwriting_another_save() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-stale-facade-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut first = Session::create_with_id("source_conflict".into(), None, None);
    first.add_message(Role::User, text("base"));
    first.save()?;
    let mut stale = Session::load(&first.id)?;
    first.add_message(Role::Assistant, text("new source"));
    first.save()?;
    stale.add_message(Role::Assistant, text("stale"));
    assert!(stale.save().unwrap_err().to_string().contains("SourceConflict"));
    let history = Session::load(&first.id)?.history_messages()?;
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].content_preview(), "new source");
    Ok(())
}

/// A live turn must be able to finish after another writer records a resume
/// marker for the same session.
///
/// This is the product path behind `SourceConflict: session originals changed
/// since this facade was loaded`. A turn parked on an approval keeps its facade
/// open; when the approval arrives, the ambient runner records "a resume turn
/// was created for this request" by appending a `MetadataChanged` marker to the
/// same log. The marker restates the metadata the head already projects, so it
/// changes nothing the running turn depends on — but the turn's own save used to
/// compare the whole-file hash, see a difference, and drop its answer.
///
/// The test writes the marker through the real store rather than mocking the
/// conflict away, and asserts on the outcome the user sees: the turn's final
/// message is in the transcript.
#[test]
fn a_resume_marker_written_mid_turn_does_not_drop_the_turn() -> Result<()> {
    use horon_agent_session_store as store;

    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-concurrent-marker-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);

    let mut live = Session::create_with_id("concurrent_marker".into(), None, None);
    live.add_message(Role::User, text("do the long job"));
    live.save()?;

    // A second facade, exactly as the ambient runner builds one, records the
    // resume marker while the first is still mid-turn.
    Session::append_resume_key(&live.id, "req_mid_turn")?;

    // The turn finishes and writes its answer through the same facade it began
    // with. Before the fix this returned `SourceConflict` and the answer was lost.
    live.add_message(Role::Assistant, text("RESULT approved"));
    live.save()?;

    let reloaded = Session::load(&live.id)?;
    let history = reloaded.history_messages()?;
    assert_eq!(history.len(), 2, "the turn's own message must reach the transcript");
    assert_eq!(history[1].content_preview(), "RESULT approved");
    assert!(
        Session::journal_has_resume_key(&live.id, "req_mid_turn")?,
        "adopting the marker must keep the other writer's record"
    );

    // The marker is inert: replaying it must not have changed the metadata the
    // turn wrote, and the log must hold exactly one marker for this request.
    let log = std::fs::read_to_string(live.event_log_path()?)?;
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("\"resume_key\":\"req_mid_turn\""))
            .count(),
        1,
        "the marker must be recorded once"
    );

    // The adopted log stays a single chain: every event after the first has a
    // parent, so the answer is not a second branch the reader would have to pick.
    let id = store::SessionId::parse(&live.id)?;
    let paths = store::SessionPaths::new(home_path.join("sessions"));
    let report = store::full_scan(&paths, &id)?;
    assert!(report.damage.is_none(), "the adopted log must still parse");
    assert!(
        report
            .events
            .iter()
            .skip(1)
            .all(|event| event.parent_event_id.is_some()),
        "adopting a metadata tail must not start a new root"
    );
    Ok(())
}

/// `horon session move` and `rename` write to a session that a server still has
/// open. Its next save must not put the old folder and name back.
#[test]
fn a_save_keeps_the_folder_and_name_another_process_gave() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-outside-edits-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut live = Session::create_with_id("outside_edits".into(), None, None);
    live.working_dir = Some("/old".into());
    live.add_message(Role::User, text("hi"));
    live.save()?;

    let mut other = Session::load(&live.id)?;
    other.working_dir = Some("/new".into());
    other.rename_title(Some("theirs".into()));
    other.save()?;
    drop(other);
    live.add_message(Role::Assistant, text("done"));
    live.save()?;
    for session in [&live, &Session::load(&live.id)?] {
        assert_eq!(session.working_dir.as_deref(), Some("/new"));
        assert_eq!(session.display_title(), Some("theirs"));
        assert_eq!(session.history_messages()?.len(), 2);
    }

    // A name given on both sides stays the one of the save that comes last, and
    // a save with nothing of its own takes the folder over too.
    let mut other = Session::load(&live.id)?;
    other.rename_title(Some("theirs again".into()));
    other.save()?;
    drop(other);
    live.rename_title(Some("ours".into()));
    live.save()?;
    let mut other = Session::load(&live.id)?;
    assert_eq!(other.display_title(), Some("ours"));
    other.working_dir = Some("/newer".into());
    other.mark_saved(Some("pinned".into()));
    other.save()?;
    drop(other);
    assert!(live.sync_outside_metadata()?);
    assert_eq!(live.working_dir.as_deref(), Some("/newer"));
    assert!(live.saved);
    assert_eq!(live.save_label.as_deref(), Some("pinned"));
    live.save()?;
    let reloaded = Session::load(&live.id)?;
    assert_eq!(reloaded.working_dir.as_deref(), Some("/newer"));
    assert!(reloaded.saved);
    assert_eq!(reloaded.save_label.as_deref(), Some("pinned"));

    // Outside edits to unmerged fields (such as trim_chars) are not silently
    // reverted by a no-op save: they stay a SourceConflict.
    let mut other = Session::load(&live.id)?;
    other.trim_chars = Some(900);
    other.save()?;
    drop(other);
    assert!(!live.sync_outside_metadata()?);
    let conflict = live.save().unwrap_err().to_string();
    assert!(conflict.contains("SourceConflict"), "{conflict}");
    assert_eq!(Session::load(&live.id)?.trim_chars, Some(900));
    Ok(())
}

#[test]
fn renderer_rewind_selects_original_head_and_undo_restores_it() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-rewind-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("rewind_events".into(), None, None);
    session.add_message(Role::User, text("one"));
    session.add_message(Role::Assistant, text("two"));
    session.add_message(Role::User, text("three"));
    session.save()?;
    let head = session.selected_event_head().unwrap();
    let original = std::fs::read(session.event_log_path()?)?;
    assert_eq!(session.rewind_to_rendered_message(1)?, 2);
    assert_eq!(session.history_messages()?.len(), 1);
    session.select_event_head(&head)?;
    assert_eq!(session.history_messages()?.len(), 3);
    assert!(std::fs::read(session.event_log_path()?)?.starts_with(&original));
    Ok(())
}

#[test]
fn failed_sync_has_no_success_and_retries_the_reserved_event_ids() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-retry-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("retry_events".into(), None, None);
    let mut fail = true;
    session.set_event_io_hook(Box::new(move |point| {
        if point == horon_agent_session_store::IoPoint::LogDataSync && fail {
            fail = false;
            return Err(std::io::Error::other("injected sync failure"));
        }
        Ok(())
    }))?;
    session.add_message(Role::User, text("durable exactly once"));
    assert!(session.save().is_err());
    let reserved = session.pending_event_ids();
    assert!(!reserved.is_empty());
    session.save()?;
    assert!(session.pending_event_ids().is_empty());
    let events = std::fs::read_to_string(session.event_log_path()?)?;
    for id in reserved {
        let count = events
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?
            .iter()
            .filter(|event| event["event_id"] == id)
            .count();
        assert_eq!(count, 1);
    }
    assert_eq!(Session::load(&session.id)?.history_messages()?.len(), 1);
    Ok(())
}

#[test]
fn compaction_releases_prefix_but_export_and_renderer_keep_full_history() -> Result<()> {
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-event-store-compaction-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut session = Session::create_with_id("bounded_context".into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("test-model".into());
    session.route_api_method = Some("openai-api".into());
    session.add_message(Role::User, text("old question"));
    session.add_message(Role::Assistant, text("old answer"));
    session.add_message(Role::User, text("current question"));
    session.save()?;
    let prefix = std::fs::read(session.event_log_path()?)?;
    session.compaction = Some(StoredCompactionState {
        summary_text: "old question answered".into(),
        openai_encrypted_content: None,
        native_window: Vec::new(),
        native_route: None,
        covers_up_to_turn: 2,
        original_turn_count: 3,
        compacted_count: 2,
        structured: None,
    });
    session.save()?;
    assert_eq!(session.active_context().len(), 1);
    assert_eq!(session.active_history_offset(), 2);
    assert_eq!(session.history_messages()?.len(), 3);
    assert_eq!(session.compaction_for_active_context().unwrap().compacted_count, 0);
    assert!(std::fs::read(session.event_log_path()?)?.starts_with(&prefix));
    let loaded = Session::load(&session.id)?;
    assert_eq!(loaded.active_context().len(), 1);
    let rendered = render_messages(&loaded);
    assert!(rendered.iter().any(|row| row.content == "old answer"));
    assert!(rendered.iter().any(|row| row.content == "current question"));
    assert_eq!(serde_json::to_value(&loaded)?["messages"].as_array().unwrap().len(), 3);
    assert_eq!(loaded.history_page(None, 2)?.len(), 2);
    Ok(())
}

#[test]
fn a_torn_tail_is_refused_until_recovery_rewrites_the_complete_prefix() -> Result<()> {
    use horon_agent_session_store as store;
    let _lock = tests::lock_env();
    let (_home_dir, home_path) = canonical_tempdir("horon-agent-source-hash-torn-")?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", &home_path);
    let mut live = Session::create_with_id("source_hash_torn".into(), None, None);
    live.add_message(Role::User, text("first"));
    live.add_message(Role::Assistant, text("second"));
    live.save()?;
    // Nothing reads the log behind this test's back while it is cut.
    crate::session::settle_derived_files();
    let log = live.event_log_path()?;
    let original = std::fs::read(&log)?;
    std::fs::write(&log, &original[..original.len() - 10])?;
    let id = store::SessionId::parse(&live.id)?;
    let paths = store::SessionPaths::new(home_path.join("sessions"));

    let error = crate::session::event_store::graph(&paths, &id).expect_err("a torn tail must not replay");
    assert!(
        error
            .to_string()
            .contains("incomplete original tail requires writer recovery"),
        "expected writer recovery, got {error}"
    );

    let read_error = Session::load(&live.id).expect_err("a torn tail must not load as history");
    // The cache rebuild and the replay both refuse it. Which one meets it first
    // depends on the derived files the session has.
    let reason = read_error.to_string();
    assert!(
        reason.contains("torn original") || reason.contains("incomplete original tail"),
        "expected a refused torn original, got {read_error}"
    );
    assert_eq!(
        std::fs::read(&log)?,
        original[..original.len() - 10].to_vec(),
        "a refused read must not repair the original behind the caller"
    );

    drop(live);
    let recovered = store::SessionPaths::new(home_path.join("recovered"));
    let report = store::recover_to(&paths, &id, &recovered)?;
    assert!(
        !report.torn_tail.is_empty(),
        "the report must name the torn bytes it dropped"
    );
    assert!(report.events.len() >= 2, "the complete records must survive");
    let rewritten = std::fs::read(recovered.events_log(&id)?)?;
    assert_eq!(
        rewritten.len() as u64,
        report.complete_offset,
        "recovery writes exactly the complete prefix the scan reached"
    );
    assert_eq!(
        rewritten,
        original[..rewritten.len()].to_vec(),
        "recovery keeps every complete record byte for byte"
    );
    assert!(
        rewritten.len() + report.torn_tail.len() < original.len(),
        "the torn bytes the scan found stop before the truncated end"
    );
    Ok(())
}

// ---- streaming commit validation (plan task 4) ------------------------------
