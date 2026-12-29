use super::*;
use crate::cli::args::ApprovalVerdictArg;
#[test]
fn continue_selects_latest_unarchived_session_in_workspace() -> Result<()> {
    use crate::message::{ContentBlock, Role};

    let home = TestHome::new();
    let workspace = tempfile::tempdir()?;
    let cwd = workspace.path().canonicalize()?;
    let other = tempfile::tempdir()?;
    let home = home._dir.path().canonicalize()?;
    let baseline = horon_agent_time::Timestamp::now();
    for (id, path, activity, archived) in [
        ("session_continue_latest", cwd.as_path(), 2000, false),
        ("session_continue_older", cwd.as_path(), 1000, false),
        ("session_continue_archived", cwd.as_path(), 3000, true),
        ("session_continue_elsewhere", other.path(), 4000, false),
        ("session_continue_damaged", cwd.as_path(), 5000, false),
    ] {
        let mut session = session::Session::create_with_id(id.to_owned(), None, None);
        session.working_dir = Some(path.display().to_string());
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "saved conversation".to_owned(),
                cache_control: None,
            }],
        );
        session.last_active_at = Some(baseline + horon_agent_time::Duration::seconds(activity));
        session.save()?;
        if archived {
            session.record_archive(true, "test")?;
        }
    }
    // A child of an agent is not the person's conversation; a fork is.
    let child = |id: &str, activity: i64, branch: bool| -> Result<()> {
        let parent = Some("session_continue_latest".to_owned());
        let mut session = session::Session::create_with_id(id.to_owned(), parent, None);
        session.working_dir = Some(cwd.display().to_string());
        session.last_active_at = Some(baseline + horon_agent_time::Duration::seconds(activity));
        if branch {
            session.mark_branch();
        }
        session.save()
    };
    child("session_continue_worker", 6000, false)?;
    // One damaged session must not hide the others.
    session::settle_derived_files();
    let log = home.join("sessions/session_continue_damaged/events.jsonl");
    std::fs::write(&log, std::fs::read_to_string(&log)?.replacen("\n{", "\n#", 1))?;
    for resumes_here in [true, false] {
        assert_eq!(
            latest_workspace_session(&home, &cwd, resumes_here)?,
            "session_continue_latest"
        );
    }
    child("session_continue_fork", 2500, true)?;
    assert_eq!(latest_workspace_session(&home, &cwd, false)?, "session_continue_fork");
    let empty = cwd.join("empty");
    assert_eq!(
        latest_workspace_session(&home, &empty, false).unwrap_err().to_string(),
        format!("No eligible saved session in workspace {}", empty.display())
    );
    let renamed = cwd.with_extension("renamed");
    std::fs::rename(&cwd, &renamed)?;
    let error = latest_workspace_session(&home, &renamed, false)
        .unwrap_err()
        .to_string();
    std::fs::rename(&renamed, &cwd)?;
    assert!(
        error.contains("session move session_continue_fork . --apply"),
        "{error}"
    );

    // An empty or relative stored working_dir must never produce a bogus `None == None`
    // move hint when `--continue` runs at a filesystem root or matching leaf name.
    let save_with_dir = |id: &str, dir: String, activity: i64| -> Result<()> {
        let mut session = session::Session::create_with_id(id.to_owned(), None, None);
        session.working_dir = Some(dir);
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "saved conversation".to_owned(),
                cache_control: None,
            }],
        );
        session.last_active_at = Some(baseline + horon_agent_time::Duration::seconds(activity));
        session.save()
    };
    save_with_dir("session_continue_empty_dir", String::new(), 9000)?;
    save_with_dir("session_continue_relative", "empty".to_owned(), 9500)?;
    let root_path = std::path::Path::new("/");
    let root_err = latest_workspace_session(&home, root_path, false)
        .unwrap_err()
        .to_string();
    assert!(!root_err.contains("session move"), "{root_err}");
    let empty_err = latest_workspace_session(&home, &empty, false).unwrap_err().to_string();
    assert!(!empty_err.contains("session move"), "{empty_err}");

    // A session saved with an uncanonicalized parent path (such as a symlinked
    // parent on Unix or non-verbatim path on Windows) still produces the move
    // hint after the folder is renamed and `cwd` is canonicalized.
    let real_parent = other.path().join("real-parent");
    std::fs::create_dir_all(&real_parent)?;
    let renamed_sibling = real_parent.join("sibling-after-rename");
    std::fs::create_dir_all(&renamed_sibling)?;
    let link_parent = other.path().join("parent-link");
    let uncanonical_parent =
        if horon_agent_platform::fs::symlink_file(&real_parent, &link_parent).is_ok() && link_parent.is_dir() {
            link_parent
        } else {
            real_parent.join(".")
        };
    save_with_dir(
        "session_continue_symlink_parent",
        uncanonical_parent.join("missing-before-rename").display().to_string(),
        9900,
    )?;
    let linked_err = latest_workspace_session(&home, &renamed_sibling.canonicalize()?, false)
        .unwrap_err()
        .to_string();
    assert!(
        linked_err.contains("session move session_continue_symlink_parent . --apply"),
        "{linked_err}"
    );
    Ok(())
}

/// Isolates `~/.horon` for one test and serializes env mutation.
///
/// `resolve_blocked_approval` writes the decision history, so a test that calls
/// it without this would write into the real home.
struct TestHome {
    previous: Option<std::ffi::OsString>,
    _dir: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TestHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::config::Config::invalidate_cache();
        Self {
            previous,
            _dir: dir,
            _lock: lock,
        }
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

/// A request the permission tool queued and is now blocked on, with the deny
/// timeout default an unattended run carries: the state QA reproduced.
fn queued_waiting_request(system: &crate::safety::SafetySystem) -> String {
    let request_id = crate::safety::new_request_id();
    let now = horon_agent_time::Timestamp::now();
    let queued = system.request_permission_with_timeout(
        crate::safety::PermissionRequest {
            id: request_id.clone(),
            action: "push".to_string(),
            description: "push the branch".to_string(),
            rationale: "ship the fix".to_string(),
            urgency: crate::safety::Urgency::Normal,
            wait: true,
            created_at: now,
            context: None,
            run_id: None,
            expires_at: Some(now + horon_agent_time::Duration::seconds(30)),
            default_on_timeout: crate::safety::ApprovalDefault::Deny,
        },
        std::time::Duration::from_secs(30),
    );
    assert!(
        matches!(queued, crate::safety::PermissionResult::Queued { .. }),
        "the request must queue: {queued:?}"
    );
    request_id
}

/// `skip` means "do not re-run that call", and to the live waiter that is a
/// denial: `RequestPermissionTool` renders an approved result as "Permission
/// approved", which would tell the model to go ahead with the call the
/// operator refused.
#[tokio::test]
async fn a_human_skip_reaches_the_blocked_waiter_as_a_denial() {
    let _home = TestHome::new();
    let dir = tempfile::tempdir().expect("store dir");
    let store = crate::ambient::BlockedApprovalStore::open(dir.path().join("blocked_approvals.json"));

    let waiter_system = std::sync::Arc::new(crate::safety::SafetySystem::new());
    let request_id = queued_waiting_request(&waiter_system);
    assert!(
        store
            .add(crate::ambient::BlockedApproval {
                request_id: request_id.clone(),
                ..Default::default()
            })
            .expect("add record")
    );

    let waiter = {
        let system = waiter_system.clone();
        let request_id = request_id.clone();
        tokio::spawn(async move {
            system
                .await_decision_with_poll_interval(
                    &request_id,
                    std::time::Duration::from_millis(700),
                    std::time::Duration::from_millis(10),
                )
                .await
        })
    };
    tokio::task::yield_now().await;

    let skip = ApprovalVerdictArg::Skip;
    resolve_blocked_approval(&store, &request_id, Some("call_qa_skip"), skip, None).expect("the verdict records");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .expect("the waiter must wake instead of waiting out its window")
        .expect("the waiter task must not panic");
    match result {
        crate::safety::PermissionResult::Denied { reason } => {
            let reason = reason.unwrap_or_default();
            assert!(
                reason.contains("human skip for tool call call_qa_skip"),
                "the denial must name the human verdict: {reason}"
            );
            assert!(
                !reason.contains("No decision arrived"),
                "a human skip must not read as the timeout default: {reason}"
            );
        }
        other => panic!("a skip must reach the waiter as a denial: {other:?}"),
    }
}
