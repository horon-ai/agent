use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use super::*;
use crate::agent::Agent;
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use crate::tool::{Registry, Tool, ToolContext, ToolEffects, ToolExecutionMode, ToolOutput};

struct StubProvider;

#[async_trait]
impl Provider for StubProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        anyhow::bail!("stub provider must never be called")
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

struct ProbeTool {
    name: &'static str,
    effects: ToolEffects,
    runs: Arc<AtomicUsize>,
}

impl ProbeTool {
    fn new(name: &'static str, effects: ToolEffects) -> Self {
        Self {
            name,
            effects,
            runs: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl Tool for ProbeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Probe tool that declares the effects its test needs."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object"})
    }

    fn effects(&self) -> ToolEffects {
        self.effects
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::new("probe ran"))
    }
}

struct IsolatedHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("isolated agent home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for IsolatedHome {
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
        tool_call_id: "plan-mode-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

async fn registry_with_probes() -> Registry {
    let registry = Registry::empty();
    for (name, effects) in [
        ("probe_write", ToolEffects::write()),
        ("probe_read", ToolEffects::read()),
    ] {
        registry
            .register(name.to_string(), Arc::new(ProbeTool::new(name, effects)))
            .await;
    }
    registry
}

#[tokio::test]
async fn gate_applies_on_both_dispatch_paths() {
    let session = "plan-mode-both-paths";
    clear_state(session);

    let registry = registry_with_probes().await;
    // Building the agent reads config from the isolated home, so the environment
    // guard is scoped to construction and released before the calls below await.
    let agent = {
        let _env = crate::storage::lock_test_env();
        let _home = IsolatedHome::new();
        let allowed: HashSet<String> = ["probe_write", "probe_read"].iter().map(|n| n.to_string()).collect();
        Agent::new_with_session(
            Arc::new(StubProvider),
            registry.clone(),
            Session::create_with_id(session.to_string(), None, None),
            Some(allowed),
        )
    };

    set_state(session, PlanState::Planning);

    let refusal = registry
        .execute("probe_write", serde_json::json!({}), context(session))
        .await
        .expect_err("the registry path must refuse a write while planning");
    assert_eq!(refusal.to_string(), block_message("probe_write"));

    registry
        .execute("probe_read", serde_json::json!({}), context(session))
        .await
        .expect("the registry path must allow a read while planning");

    assert!(
        agent.validate_tool_allowed_for_test("probe_write").is_err(),
        "the agent path must refuse a write while planning"
    );
    agent
        .validate_tool_allowed_for_test("probe_read")
        .expect("the agent path must allow a read while planning");

    set_state(session, PlanState::Approved);

    agent
        .validate_tool_allowed_for_test("probe_write")
        .expect("an approved plan must reopen writes on the agent path");
    registry
        .execute("probe_write", serde_json::json!({}), context(session))
        .await
        .expect("an approved plan must reopen writes on the registry path");

    clear_state(session);
}

#[test]
fn plan_mode_outlives_the_process_that_turned_it_on() {
    let _env = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let config = crate::config::Config::path().expect("config path");
    std::fs::create_dir_all(config.parent().expect("config dir")).expect("create config dir");
    std::fs::write(&config, "[tools]\nplan_mode = true\n").expect("write config");
    crate::config::Config::invalidate_cache();
    let session = "session_plan_keep";
    let restarted = || {
        clear_state(session);
        restore(session);
        state_for(session)
    };
    let submit = |id: &str| {
        let (request_id, text) = (id.to_string(), "1. edit".to_string());
        record_submission(
            session,
            SubmittedPlan {
                request_id,
                text,
                files: Vec::new(),
            },
        );
        set_state(session, PlanState::PendingApproval);
    };

    // The plan mode of one run (`horon run --plan`) ends with it.
    command(session, &["on".to_string()]).expect("on");
    assert_eq!(restarted(), PlanState::Off);

    command(session, &["on".to_string()]).expect("on");
    save(session);
    assert_eq!(restarted(), PlanState::Planning);
    submit("req-keep-1");
    assert_eq!(restarted(), PlanState::PendingApproval);
    assert_eq!(pending_plan(session).expect("the plan").text, "1. edit");
    // Answered while nothing ran.
    crate::tool::ambient::shared_safety_system()
        .record_decision("req-keep-1", false, "test", None)
        .expect("reject");
    assert_eq!(restarted(), PlanState::Planning);
    submit("req-keep-2");
    approve_pending_plan(session).expect("approve");
    assert_eq!(restarted(), PlanState::Approved);
    assert_eq!(approved_plan(session).as_deref(), Some("1. edit"));

    // A damaged record does not open the session for writes; `/plan off` does.
    let record = crate::storage::horon_agent_dir().expect("home").join("plan-mode");
    for file in std::fs::read_dir(&record).expect("records").flatten() {
        std::fs::write(file.path(), "{").expect("damage");
    }
    assert_eq!(restarted(), PlanState::Planning);
    command(session, &["off".to_string()]).expect("off");
    save(session);
    assert_eq!(restarted(), PlanState::Off);
    assert_eq!(std::fs::read_dir(&record).expect("records").count(), 0);
}

#[test]
fn plan_command_reports_clear_off_state_accepts_reject_reason_and_localizes_korean() {
    let _env = crate::storage::lock_test_env();
    let home = IsolatedHome::new();
    let cfg_path = crate::config::Config::path().expect("config path");
    std::fs::create_dir_all(cfg_path.parent().expect("config dir")).expect("create config dir");
    std::fs::write(&cfg_path, "[tools]\nplan_mode = true\n").expect("write config");
    crate::config::Config::invalidate_cache();

    let session = "plan-cmd-ux-ko";
    clear_state(session);
    crate::i18n::set_session_language_override(
        session,
        Some(horon_agent_tool_types::LanguageSetting::Explicit(Language::En)),
    );

    // `/plan off` must never contradict itself with "Plan mode is on. This session is 'off'."
    let (_data, en_off) = command(session, &["off".to_string()]).expect("/plan off in en");
    assert_eq!(en_off, "Plan mode is off for this session.");
    assert!(!en_off.contains("Plan mode is on"), "{en_off}");

    // `/plan on` -> submit -> `/plan reject <multi-word reason>` succeeds and carries the reason.
    let (_data, en_on) = command(session, &["on".to_string()]).expect("/plan on in en");
    assert!(en_on.contains("Plan mode is active"), "{en_on}");
    record_submission(
        session,
        SubmittedPlan {
            request_id: "req-reject-en".to_string(),
            text: "Step 1: edit code and run test.".to_string(),
            files: vec!["src/main.rs".to_string()],
        },
    );
    set_state(session, PlanState::PendingApproval);
    let (data, en_reject) = command(
        session,
        &[
            "reject".to_string(),
            "add".to_string(),
            "unit".to_string(),
            "tests".to_string(),
        ],
    )
    .expect("/plan reject with reason");
    assert_eq!(data["rejection_reason"], "add unit tests");
    assert_eq!(state_for(session), PlanState::Planning);
    assert!(en_reject.contains("add unit tests"), "{en_reject}");

    // Switch session to Korean and verify status, off, review, and reject with Korean reason.
    crate::i18n::set_session_language_override(
        session,
        Some(horon_agent_tool_types::LanguageSetting::Explicit(Language::Ko)),
    );
    let (_data, ko_on) = command(session, &["on".to_string()]).expect("/plan on in ko");
    assert!(ko_on.contains("계획 모드가 켜져 있습니다"), "{ko_on}");

    record_submission(
        session,
        SubmittedPlan {
            request_id: "req-reject-ko".to_string(),
            text: "1단계: 수정 후 회귀 시험 및 검증 실행".to_string(),
            files: vec!["src/main.rs".to_string()],
        },
    );
    set_state(session, PlanState::PendingApproval);
    let (_data, ko_review) = command(session, &["review".to_string()]).expect("/plan review in ko");
    assert!(ko_review.contains("검토 결과입니다"), "{ko_review}");
    assert!(ko_review.contains("지적 사항이 없습니다"), "{ko_review}");

    // A flawed plan under Korean renders every finding detail in Korean (never mixed English).
    record_submission(
        session,
        SubmittedPlan {
            request_id: "req-flawed-ko".to_string(),
            text: "코드만 수정".to_string(),
            files: vec!["../escape.rs".to_string(), "../escape.rs".to_string()],
        },
    );
    let (_data, ko_flawed) = command(session, &["review".to_string()]).expect("/plan review flawed in ko");
    assert!(ko_flawed.contains("작업 폴더 바깥으로 벗어납니다"), "{ko_flawed}");
    assert!(ko_flawed.contains("중복 기재되어 있습니다"), "{ko_flawed}");
    assert!(
        ko_flawed.contains("테스트, 검증 또는 빌드 단계가 본문에 없습니다"),
        "{ko_flawed}"
    );
    assert!(!ko_flawed.contains("the text names no test"), "{ko_flawed}");

    let (ko_data, ko_reject) = command(
        session,
        &[
            "reject".to_string(),
            "회귀".to_string(),
            "테스트".to_string(),
            "추가".to_string(),
        ],
    )
    .expect("/plan reject with Korean reason");
    assert_eq!(ko_data["rejection_reason"], "회귀 테스트 추가");
    assert!(
        ko_reject.contains("계획을 거부했습니다 (회귀 테스트 추가)"),
        "{ko_reject}"
    );

    let (_data, ko_off) = command(session, &["off".to_string()]).expect("/plan off in ko");
    assert!(ko_off.contains("계획 모드가 꺼져 있습니다"), "{ko_off}");

    // Non-reject commands still reject extra arguments with localized usage.
    let err = command(session, &["status".to_string(), "extra".to_string()]).expect_err("extra arg rejected");
    assert!(err.to_string().contains("사용법: /plan"), "{err}");

    crate::i18n::set_session_language_override(session, None);
    clear_state(session);
    drop(home);
}
