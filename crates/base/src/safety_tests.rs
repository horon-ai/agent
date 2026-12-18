use super::*;

pub(super) fn with_temp_home<F, T>(f: F) -> T
where
    F: FnOnce() -> T,
{
    let _guard = crate::storage::lock_test_env();
    let prev_home = std::env::var_os("HORON_HOME");
    let temp = tempfile::TempDir::new().expect("create temp dir");
    crate::env::set_var("HORON_HOME", temp.path());

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));

    match prev_home {
        Some(value) => crate::env::set_var("HORON_HOME", value),
        None => crate::env::remove_var("HORON_HOME"),
    }

    result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
}

#[test]
fn approval_default_from_config_str_fails_closed() {
    assert_eq!(ApprovalDefault::from_config_str("deny"), ApprovalDefault::Deny);
    assert_eq!(ApprovalDefault::from_config_str("approve"), ApprovalDefault::Approve);
    assert_eq!(ApprovalDefault::from_config_str("  APPROVE "), ApprovalDefault::Approve);
    assert_eq!(ApprovalDefault::from_config_str("allow"), ApprovalDefault::Approve);
    assert_eq!(ApprovalDefault::from_config_str(""), ApprovalDefault::Deny);
    assert_eq!(ApprovalDefault::from_config_str("yes"), ApprovalDefault::Deny);
    assert_eq!(ApprovalDefault::default(), ApprovalDefault::Deny);
}

// -----------------------------------------------------------------
// Bounded approval wait, cross-process decisions, and notifiers
// -----------------------------------------------------------------

fn pending_request(id: &str, default_on_timeout: ApprovalDefault) -> PermissionRequest {
    PermissionRequest {
        id: id.to_string(),
        action: "push".to_string(),
        description: "Push to origin".to_string(),
        rationale: "Ready for review".to_string(),
        urgency: Urgency::Normal,
        wait: true,
        created_at: Timestamp::now(),
        context: None,
        run_id: Some("run_test".to_string()),
        expires_at: None,
        default_on_timeout,
    }
}

fn read_history_decisions() -> Vec<Decision> {
    let path = history_path().expect("history path");
    if !path.exists() {
        return Vec::new();
    }
    let raw = std::fs::read_to_string(&path).expect("read history");
    serde_json::from_str(&raw).expect("history must stay valid JSON")
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build a test runtime")
        .block_on(future)
}

#[test]
fn await_decision_sees_a_decision_written_only_to_the_file() {
    with_temp_home(|| {
        let sys = Arc::new(SafetySystem::new());
        sys.request_permission(pending_request("req_file_only", ApprovalDefault::Deny));

        let waiter = {
            let sys = Arc::clone(&sys);
            std::thread::spawn(move || {
                block_on(sys.await_decision_with_poll_interval(
                    "req_file_only",
                    Duration::from_secs(5),
                    Duration::from_millis(10),
                ))
            })
        };

        let started = std::time::Instant::now();
        std::thread::sleep(Duration::from_millis(30));
        record_permission_via_file("req_file_only", true, "api_client", None).unwrap();

        let result = waiter.join().expect("waiter thread");
        assert!(
            matches!(result, PermissionResult::Approved { .. }),
            "a decision written only to the file must be picked up, got {result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "file-only decision must be reflected within one second, took {:?}",
            started.elapsed()
        );
    });
}

#[test]
fn await_decision_times_out_with_the_default_deny() {
    with_temp_home(|| {
        let sys = SafetySystem::new();
        sys.request_permission(pending_request("req_timeout_deny", ApprovalDefault::Deny));

        let result = block_on(sys.await_decision_with_poll_interval(
            "req_timeout_deny",
            Duration::from_millis(100),
            Duration::from_millis(10),
        ));

        assert!(
            matches!(result, PermissionResult::Denied { .. }),
            "an unanswered request with the deny default must be denied, got {result:?}"
        );
        let decisions = read_history_decisions();
        assert_eq!(decisions.len(), 1, "exactly one decision must be recorded");
        assert_eq!(decisions[0].decided_via, TIMEOUT_DEFAULT_VIA);
        assert!(!decisions[0].approved);
    });
}

#[test]
fn await_decision_never_approves_when_the_decision_lock_is_busy() {
    with_temp_home(|| {
        let sys = SafetySystem::new();
        sys.request_permission(pending_request("req_lock_busy", ApprovalDefault::Approve));

        let lock_path = decisions_lock_path().expect("decision lock path");
        std::fs::create_dir_all(lock_path.parent().expect("lock dir")).unwrap();
        let held = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open lock file");
        held.try_lock().expect("hold the decision lock");

        let result = block_on(sys.await_decision_with_poll_interval(
            "req_lock_busy",
            Duration::from_millis(40),
            Duration::from_millis(10),
        ));

        assert!(
            matches!(result, PermissionResult::Queued { .. }),
            "a lock failure must stay queued even with an approve default, got {result:?}"
        );
        assert!(read_history_decisions().is_empty());

        held.unlock().expect("release the decision lock");
    });
}

#[test]
fn corrupt_history_is_preserved_and_denies_the_timeout_default() {
    with_temp_home(|| {
        let path = history_path().expect("history path");
        std::fs::create_dir_all(path.parent().expect("history dir")).unwrap();
        std::fs::write(&path, "{ this is not json").unwrap();

        let sys = SafetySystem::new();
        assert!(sys.history_is_corrupt(), "a corrupt history must mark the system");
        sys.request_permission(pending_request("req_corrupt", ApprovalDefault::Approve));

        let result = block_on(sys.await_decision_with_poll_interval(
            "req_corrupt",
            Duration::from_millis(100),
            Duration::from_millis(10),
        ));

        assert!(
            matches!(result, PermissionResult::Denied { .. }),
            "a corrupt history must deny even with an approve default, got {result:?}"
        );

        let decisions = read_history_decisions();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].decided_via, CORRUPT_HISTORY_VIA);
        assert!(!decisions[0].approved);

        let quarantined: Vec<_> = std::fs::read_dir(path.parent().expect("history dir"))
            .expect("read history dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("history.corrupt-"))
            })
            .collect();
        assert_eq!(quarantined.len(), 1, "the corrupt file must be copied aside once");
        assert_eq!(
            std::fs::read_to_string(&quarantined[0]).expect("read quarantine copy"),
            "{ this is not json"
        );
    });
}

#[test]
fn record_decision_keeps_the_first_decision() {
    with_temp_home(|| {
        let sys = SafetySystem::new();
        sys.request_permission(pending_request("req_first_wins", ApprovalDefault::Deny));

        let first = sys
            .record_decision("req_first_wins", true, "api_client", None)
            .expect("record the first decision");
        assert!(matches!(first, RecordDecisionOutcome::Recorded(_)));

        let second = sys
            .record_decision("req_first_wins", false, TIMEOUT_DEFAULT_VIA, None)
            .expect("second write must not fail");
        match second {
            RecordDecisionOutcome::AlreadyDecided { existing } => assert!(existing.approved),
            RecordDecisionOutcome::Recorded(_) => panic!("a second decision must not be appended"),
        }

        let decisions = read_history_decisions();
        let matching: Vec<_> = decisions
            .iter()
            .filter(|decision| decision.request_id == "req_first_wins")
            .collect();
        assert_eq!(matching.len(), 1, "exactly one decision per request id");
        assert!(matching[0].approved);
        assert_eq!(matching[0].decided_via, "api_client");
    });
}
