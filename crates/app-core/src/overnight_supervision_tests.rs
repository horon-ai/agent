use super::super::handoff_trigger::overnight_handoff_tests::test_manifest;
use super::*;

/// Run `test` with a stored manifest in an isolated home.
fn with_run(run_id: &str, test: impl FnOnce(OvernightManifest)) {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("a home");
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", home.path());
    let mut manifest = test_manifest(home.path(), run_id);
    manifest.process_id = std::process::id();
    save_manifest(&manifest).expect("a stored manifest");
    test(manifest);
    match previous {
        Some(previous) => crate::env::set_var("HORON_HOME", previous),
        None => crate::env::remove_var("HORON_HOME"),
    }
}

#[test]
fn a_coordinator_without_work_is_asked_less_and_less_often() {
    let minutes = |idle| wait_after(idle).map(|wait| wait.as_secs() / 60);
    assert_eq!(minutes(0), None);
    assert_eq!(minutes(1), None, "the first idle turn gets one search for other tasks");
    assert_eq!(
        [2, 3, 4, 5, 60].map(minutes),
        [Some(5), Some(10), Some(20), Some(30), Some(30)]
    );
}

#[test]
fn a_cancel_survives_what_the_supervisor_writes() {
    with_run("cancelled-run", |started| {
        request_cancel(&started).expect("the request is stored");
        // The supervisor still holds the manifest it read before.
        record_event(&started, "turn", "a turn".to_string(), json!({}), true).expect("an event");
        assert!(cancel_requested(&started.run_id).expect("a stored manifest"));
    });
}

#[test]
fn a_run_ends_with_the_server_that_supervised_it() {
    with_run("lost-run", |manifest| {
        let supervision = supervise(&manifest.run_id);
        let kept = settle_lost_run(manifest.clone()).expect("settled");
        assert_eq!(kept.status, OvernightRunStatus::Running);

        drop(supervision);
        let ended = settle_lost_run(manifest.clone()).expect("settled");
        assert_eq!(ended.status, OvernightRunStatus::Failed);
        let stored = load_manifest(&manifest.run_id).expect("a stored manifest");
        assert_eq!(stored.status, OvernightRunStatus::Failed);
    });
}
