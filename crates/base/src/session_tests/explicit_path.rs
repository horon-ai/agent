use super::*;

#[test]
fn loader_boundary_id_lookup_prefers_events_and_refuses_corrupt_events() -> anyhow::Result<()> {
    let _lock = tests::lock_env();
    let home = tempfile::tempdir()?;
    let _home = tests::EnvVarGuard::set("HORON_HOME", home.path());
    let mut canonical = Session::create_with_id("requested_id".into(), None, None);
    canonical.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "canonical event truth".into(),
            cache_control: None,
        }],
    );
    canonical.save()?;
    let log = canonical.event_log_path()?;
    let original = std::fs::read(&log)?;
    drop(canonical);
    let shadow = session_path("requested_id")?;
    let unrelated = Session::create_with_id("different_id".into(), None, None);
    crate::storage::write_json(&shadow, &unrelated)?;
    let shadow_bytes = std::fs::read(&shadow)?;

    let loaded = Session::load("requested_id")?;
    assert_eq!(loaded.id, "requested_id");
    assert_eq!(loaded.history_messages()?[0].content_preview(), "canonical event truth");
    assert_eq!(Session::load_from_path(&shadow)?.id, "different_id");
    assert_eq!(std::fs::read(&log)?, original);
    assert_eq!(std::fs::read(&shadow)?, shadow_bytes);

    // An invalid legacy shadow cannot hide an already valid canonical log.
    std::fs::write(&shadow, b"not JSON")?;
    assert_eq!(Session::load("requested_id")?.id, "requested_id");
    assert_eq!(std::fs::read(&shadow)?, b"not JSON");
    assert_eq!(std::fs::read(&log)?, original);

    // A corrupt canonical log cannot silently fall back to a valid snapshot.
    crate::storage::write_json(&shadow, &loaded)?;
    let fallback = std::fs::read(&shadow)?;
    drop(loaded);
    std::fs::write(&log, b"invalid event\n")?;
    assert!(Session::load("requested_id").is_err());
    assert_eq!(std::fs::read(&log)?, b"invalid event\n");
    assert_eq!(std::fs::read(&shadow)?, fallback);
    Ok(())
}
