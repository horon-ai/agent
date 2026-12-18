#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{Tool, ToolContext};
use crate::plan_mode::{self, PlanState};
use crate::tool::ToolExecutionMode;
use serde_json::json;
struct HomeGuard {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl HomeGuard {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("isolated agent home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }

    fn with_config(contents: &str) -> Self {
        let guard = Self::new();
        let path = crate::config::Config::path().expect("config path");
        std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config parent");
        std::fs::write(&path, contents).expect("write config");
        crate::config::Config::invalidate_cache();
        guard
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

fn context(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "submit-plan-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

#[test]
fn submit_plan_moves_state_to_pending_then_approved() {
    let _env = crate::storage::lock_test_env();
    let _home = HomeGuard::with_config("[tools]\nplan_mode = true\n");
    let session = "submit-plan-pending-then-approved";
    plan_mode::clear_state(session);
    plan_mode::set_state(session, PlanState::Planning);

    let plan = "# Plan\n\n1. Read the module.\n2. Change one function.\n3. Run the test.";
    runtime().block_on(async {
        let output = super::SubmitPlanTool::new()
            .execute(
                json!({"plan": plan, "files": ["crates/base/src/config.rs"]}),
                context(session),
            )
            .await
            .expect("a valid plan must be queued");

        assert_eq!(
            plan_mode::state_for(session),
            PlanState::PendingApproval,
            "a submission must park the session in pending approval"
        );
        assert!(
            !plan_mode::allows_effects(session, crate::tool::ToolEffects::write()),
            "pending approval stays read-only"
        );

        let metadata = output.metadata.expect("the output carries the request id");
        let request_id = metadata["request_id"].as_str().expect("request id").to_string();
        let pending = plan_mode::pending_plan(session).expect("the plan text is kept");
        assert_eq!(pending.text, plan);
        assert_eq!(pending.request_id, request_id);
        assert_eq!(pending.files, vec!["crates/base/src/config.rs".to_string()]);

        assert!(
            super::SubmitPlanTool::new()
                .execute(json!({"plan": "# Second plan"}), context(session))
                .await
                .is_err(),
            "a second submission must wait for the first answer"
        );

        assert_eq!(
            plan_mode::observe_decision(&request_id, true).as_deref(),
            Some(session),
            "an approval recorded on the queue must move this session"
        );
        assert_eq!(plan_mode::state_for(session), PlanState::Approved);
        assert!(
            plan_mode::allows_effects(session, crate::tool::ToolEffects::write()),
            "an approved plan reopens writes"
        );
        assert!(
            plan_mode::pending_plan(session).is_none(),
            "the answered submission is no longer pending"
        );
        assert_eq!(plan_mode::approved_plan(session).as_deref(), Some(plan));
    });

    plan_mode::clear_state(session);
}

#[test]
fn an_opted_in_session_approves_its_own_plan_and_another_still_waits() {
    let _env = crate::storage::lock_test_env();
    let _home = HomeGuard::with_config("[tools]\nplan_mode = true\n");
    let (opted_in, waiting) = ("submit-plan-opted-in", "submit-plan-not-opted-in");
    for session in [opted_in, waiting] {
        plan_mode::clear_state(session);
        plan_mode::set_state(session, PlanState::Planning);
    }
    plan_mode::allow_unattended_approval(opted_in);

    runtime().block_on(async {
        let tool = super::SubmitPlanTool::new();
        tool.execute(json!({"plan": "# Plan\n\nChange one function."}), context(opted_in))
            .await
            .expect("the opted-in submission succeeds");
        tool.execute(json!({"plan": "# Other plan"}), context(waiting))
            .await
            .expect("the other submission succeeds");
    });

    assert_eq!(plan_mode::state_for(opted_in), PlanState::Approved);
    assert_eq!(
        plan_mode::approved_plan(opted_in).as_deref(),
        Some("# Plan\n\nChange one function.")
    );
    assert_eq!(plan_mode::state_for(waiting), PlanState::PendingApproval);
    assert!(plan_mode::pending_plan(waiting).is_some());
    for session in [opted_in, waiting] {
        plan_mode::clear_state(session);
    }
}
