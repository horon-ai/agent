#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{clone_split_session, clone_split_session_at, create_transfer_child_session, handle_rename_session};
use crate::agent::Agent;
use crate::message::{ContentBlock, Role};
use crate::protocol::ServerEvent;
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use anyhow::Result;
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock, mpsc};
struct MockProvider;

#[path = "initial_title_tests.rs"]
mod initial_title_tests;

#[async_trait]
impl Provider for MockProvider {
    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!(
            "mock provider complete should not be called in client_actions tests"
        ))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockProvider)
    }
}

#[test]
fn clone_split_session_uses_persisted_session_state() {
    let _guard = crate::storage::lock_test_env();
    let _home = SplitTestHome::new();
    std::fs::write(_home.path().join("config.toml"), "[tools]\nplan_mode = true\n").expect("write config");
    crate::config::Config::invalidate_cache();

    let mut parent = crate::session::Session::create_with_id("session_parent_split_test".to_string(), None, None);
    parent.working_dir = Some("/tmp/horon-agent-split-test".to_string());
    parent.model = Some("gpt-test".to_string());
    parent.system_prompt = Some("forked system prompt".into());
    parent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "hello from parent".to_string(),
            cache_control: None,
        }],
    );
    parent.compaction = Some(crate::session::StoredCompactionState {
        summary_text: "summary".to_string(),
        openai_encrypted_content: None,
        native_route: None,
        native_window: Vec::new(),
        covers_up_to_turn: 1,
        original_turn_count: 1,
        compacted_count: 1,
        structured: None,
    });
    parent.reasoning_effort = Some("high".into());
    parent.subagent_model = Some("small-model".into());
    parent.autoreview_enabled = Some(true);
    parent.set_additional_dirs(vec!["/srv/library".into()]);
    parent.save().expect("save parent");

    let mut unsaved_parent = parent.clone();
    unsaved_parent.model = Some("unsaved-model".into());
    unsaved_parent.system_prompt = Some("unsaved prompt".into());
    unsaved_parent.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "unfinished turn".into(),
            cache_control: None,
        }],
    );
    let tz = horon_agent_time::TimezoneSetting::parse_strict("Asia/Seoul").expect("seoul tz");
    crate::timezone::set_session_timezone_override(&parent.id, Some(tz));
    crate::plan_mode::set_state(&parent.id, crate::plan_mode::PlanState::Planning);
    let (child_id, _child_name) =
        clone_split_session(&parent.id, Some(&unsaved_parent), false, None).expect("clone split");
    let child = crate::session::Session::load(&child_id).expect("load child");

    // What the user chose for the conversation goes on in the branch.
    assert_eq!(child.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(child.subagent_model.as_deref(), Some("small-model"));
    assert_eq!(child.autoreview_enabled, Some(true));
    assert_eq!(child.additional_dirs(), ["/srv/library"]);
    assert_eq!(crate::timezone::session_timezone_override(&child_id), Some(tz));
    // Unattached forks write plan mode to disk without leaking into the global live map;
    // restoring the child on attach activates Planning.
    assert_eq!(crate::plan_mode::state_for(&child_id), crate::plan_mode::PlanState::Off);
    crate::plan_mode::restore(&child_id);
    let planning = crate::plan_mode::PlanState::Planning;
    assert_eq!(crate::plan_mode::state_for(&child_id), planning);
    let (side, _) = clone_split_session(&parent.id, Some(&unsaved_parent), true, None).expect("side split");
    crate::plan_mode::restore(&side);
    assert_ne!(
        crate::plan_mode::state_for(&side),
        planning,
        "a side question only reads anyway"
    );
    for id in [&parent.id, &child_id, &side] {
        crate::plan_mode::clear_state(id);
        crate::timezone::clear_session_timezone(id);
    }

    assert_eq!(child.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(child.system_prompt, parent.system_prompt);
    assert_eq!(
        child.active_context().len(),
        parent.active_context().len() + 1,
        "fork should inherit the transcript plus one fork notice"
    );
    assert_eq!(
        child.active_context()[0].content_preview(),
        parent.active_context()[0].content_preview()
    );
    let fork_notice = child.active_context().last().expect("fork notice message");
    assert_eq!(
        fork_notice.display_role,
        Some(crate::session::StoredDisplayRole::System),
        "fork notice must be hidden from the visible transcript"
    );
    let fork_notice_text = fork_notice.content_preview();
    assert!(
        fork_notice_text.contains("forked") && fork_notice_text.contains(parent.id.as_str()),
        "fork notice should mention the parent session: {fork_notice_text}"
    );
    assert_eq!(child.compaction, parent.compaction);
    assert_eq!(child.working_dir, parent.working_dir);
    assert_eq!(child.model, parent.model);
    assert_eq!(child.status, crate::session::SessionStatus::Closed);
    assert_ne!(child.id, parent.id);
}

#[test]
fn handoff_and_boundary_fork_inherit_choices_timezone_and_plan_mode_safely() {
    let _guard = crate::storage::lock_test_env();
    let _home = SplitTestHome::new();
    std::fs::write(_home.path().join("config.toml"), "[tools]\nplan_mode = true\n").expect("write config");
    crate::config::Config::invalidate_cache();

    let mut parent = crate::session::Session::create_with_id("session_handoff_branch_parent".to_string(), None, None);
    parent.working_dir = Some("/work".to_string());
    parent.shell_dir = Some(crate::session::ShellDir {
        root: "/work".into(),
        dir: "/work/sub".into(),
    });
    parent.reasoning_effort = Some("high".into());
    parent.reasoning_effort_pinned = true;
    parent.subagent_model = Some("small-model".into());
    parent.autoreview_enabled = Some(true);
    parent.autojudge_enabled = Some(true);
    parent.set_additional_dirs(vec!["/srv/library".into()]);
    parent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "turn one".into(),
            cache_control: None,
        }],
    );
    parent.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "answer one".into(),
            cache_control: None,
        }],
    );
    let boundary_id = parent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "turn two".into(),
            cache_control: None,
        }],
    );
    parent.save().expect("save parent");

    let tz = horon_agent_time::TimezoneSetting::parse_strict("America/New_York").expect("ny tz");
    crate::timezone::set_session_timezone_override(&parent.id, Some(tz));
    crate::plan_mode::set_state(&parent.id, crate::plan_mode::PlanState::Planning);

    // 1. Boundary fork keeps user choices and timezone while clearing shell_dir and compaction.
    let (boundary_child_id, _) =
        clone_split_session_at(&parent.id, &boundary_id, Some(&parent)).expect("boundary split");
    let boundary_child = crate::session::Session::load(&boundary_child_id).expect("load boundary child");
    assert_eq!(boundary_child.reasoning_effort.as_deref(), Some("high"));
    assert!(boundary_child.reasoning_effort_pinned);
    assert_eq!(boundary_child.autojudge_enabled, Some(true));
    assert_eq!(boundary_child.additional_dirs(), ["/srv/library"]);
    assert_eq!(boundary_child.shell_dir, None);
    assert_eq!(boundary_child.compaction, None);
    assert_eq!(crate::timezone::session_timezone_override(&boundary_child_id), Some(tz));
    crate::plan_mode::restore(&boundary_child_id);
    assert_eq!(
        crate::plan_mode::state_for(&boundary_child_id),
        crate::plan_mode::PlanState::Planning
    );

    // 2. Normal handoff inherits choices, timezone, and read-only plan mode.
    let (handoff_id, _) = create_transfer_child_session(&parent.id, &parent, None).expect("handoff");
    let handoff = crate::session::Session::load(&handoff_id).expect("load handoff");
    assert_eq!(handoff.reasoning_effort.as_deref(), Some("high"));
    assert!(handoff.reasoning_effort_pinned);
    assert_eq!(handoff.subagent_model.as_deref(), Some("small-model"));
    assert_eq!(handoff.autoreview_enabled, Some(true));
    assert_eq!(handoff.autojudge_enabled, Some(true));
    assert_eq!(handoff.additional_dirs(), ["/srv/library"]);
    assert_eq!(crate::timezone::session_timezone_override(&handoff_id), Some(tz));
    assert_eq!(
        crate::plan_mode::state_for(&handoff_id),
        crate::plan_mode::PlanState::Off
    );
    crate::plan_mode::restore(&handoff_id);
    assert_eq!(
        crate::plan_mode::state_for(&handoff_id),
        crate::plan_mode::PlanState::Planning
    );

    // 3. Consult handoff preserves consult classification and skips plan-mode inheritance.
    let mut consult_parent = parent.clone();
    consult_parent.consult = true;
    let (consult_handoff_id, _) =
        create_transfer_child_session(&parent.id, &consult_parent, None).expect("consult handoff");
    let consult_handoff = crate::session::Session::load(&consult_handoff_id).expect("load consult handoff");
    assert!(consult_handoff.consult);
    crate::plan_mode::restore(&consult_handoff_id);
    assert_eq!(
        crate::plan_mode::state_for(&consult_handoff_id),
        crate::plan_mode::PlanState::Off
    );

    for id in [&parent.id, &boundary_child_id, &handoff_id, &consult_handoff_id] {
        crate::plan_mode::clear_state(id);
        crate::timezone::clear_session_timezone(id);
    }
}

#[test]
fn a_consult_fork_stores_the_flag_and_no_fork_can_widen_it() {
    let _guard = crate::storage::lock_test_env();
    let _home = SplitTestHome::new();

    let mut parent = crate::session::Session::create_with_id("session_consult_parent".to_string(), None, None);
    parent.working_dir = Some("/tmp/horon-agent-consult-test".to_string());
    parent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "parent turn".into(),
            cache_control: None,
        }],
    );
    parent.save().expect("save parent");

    let (consult_id, _) = clone_split_session(&parent.id, None, true, None).expect("consult split");
    let consult = crate::session::Session::load(&consult_id).expect("load consult");
    assert!(
        consult.consult,
        "the consult classification must be stored before the child id is answered"
    );

    // The classification only ever narrows: a normal fork of a consult child
    // cannot become a full-permission session, while a normal parent's fork
    // stays ordinary.
    let (narrow_id, _) = clone_split_session(&consult_id, None, false, None).expect("fork of consult");
    let narrow = crate::session::Session::load(&narrow_id).expect("load fork of consult");
    assert!(narrow.consult, "a consult child was copied into a wider session");

    let (plain_id, _) = clone_split_session(&parent.id, None, false, None).expect("normal split");
    let plain = crate::session::Session::load(&plain_id).expect("load normal");
    assert!(!plain.consult, "a normal fork inherited the consult classification");
}

#[test]
fn clone_split_session_succeeds_on_fresh_home_before_sessions_dir_exists() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("fresh horon home");
    let prev_home = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp.path());
    assert!(
        !temp.path().join("sessions").exists(),
        "precondition: fresh HORON_HOME has no sessions directory yet"
    );

    let mut unsaved_parent =
        crate::session::Session::create_with_id("session_fresh_side_parent".to_string(), None, None);
    unsaved_parent.working_dir = Some("/tmp/fresh-side-work".to_string());
    unsaved_parent.model = Some("mock-ko".to_string());

    let result = clone_split_session(&unsaved_parent.id, Some(&unsaved_parent), true, None);
    if let Ok((child_id, _)) = &result {
        let child = crate::session::Session::load(child_id).expect("load saved consult child");
        assert!(child.consult);
        assert_eq!(child.parent_id.as_deref(), Some(unsaved_parent.id.as_str()));
        assert_eq!(child.working_dir.as_deref(), Some("/tmp/fresh-side-work"));
    }

    if let Some(prev_home) = prev_home {
        crate::env::set_var("HORON_HOME", prev_home);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
    result.expect("consult split on a brand-new home must fall back to the live parent");
}

struct SplitTestHome {
    _directory: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
}

impl SplitTestHome {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("split test home");
        // The event store owns `sessions/` under the agent home and refuses any
        // directory that is not owner-private; create it at 0700 so a load of a
        // never-saved session reports NotFound instead of an unusable root.
        crate::storage::create_store_dir(&directory.path().join("sessions"), false).expect("create sessions dir");
        let previous_home = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", directory.path());
        crate::config::Config::invalidate_cache();
        Self {
            _directory: directory,
            previous_home,
        }
    }

    fn path(&self) -> &std::path::Path {
        self._directory.path()
    }
}

impl Drop for SplitTestHome {
    fn drop(&mut self) {
        if let Some(home) = &self.previous_home {
            crate::env::set_var("HORON_HOME", home);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
        crate::config::Config::invalidate_cache();
    }
}

async fn new_split_test_agent() -> Arc<Mutex<Agent>> {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider.clone()).await;
    Arc::new(Mutex::new(Agent::new_with_initial_working_dir(
        provider,
        registry,
        Some("/project/empty-split"),
    )))
}
