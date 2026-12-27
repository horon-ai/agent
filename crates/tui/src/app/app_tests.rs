//! Terminal app behavior under harness events.

use super::*;
fn app() -> App {
    let (_sender, receiver) = mpsc::channel();
    App::new("socket · session".to_string(), receiver)
}

#[test]
fn approval_resolves_only_for_its_own_request() {
    let mut app = app();
    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".into(),
        request_id: "r1".into(),
        action: "bash".into(),
        expires_at: None,
    });
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "other".into(),
        approved: true,
        via: "file".into(),
        resolved_by: "tool".into(),
    });
    assert!(app.prompt.is_some(), "an unrelated resolution closed the prompt");
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "r1".into(),
        approved: false,
        via: "inline".into(),
        resolved_by: "tool".into(),
    });
    assert!(app.prompt.is_none());
}

/// A call still running when its turn stops: only the reader's own interrupt
/// reads as cancelled; a provider failure ends it with the neutral sentence.
#[test]
fn only_an_interrupted_turn_cancels_its_running_calls() {
    for (reason, expected) in [
        (TurnStopReason::Interrupted, crate::transcript::TURN_STOPPED),
        (TurnStopReason::Failure, crate::transcript::TURN_ENDED),
        (TurnStopReason::LimitReached, crate::transcript::TURN_ENDED),
    ] {
        let mut app = app();
        app.apply_event(&ApiEvent::ToolStart {
            session_id: "s1".into(),
            call_id: "c1".into(),
            name: "bash".into(),
        });
        app.apply_event(&ApiEvent::ToolExec {
            session_id: "s1".into(),
            call_id: "c1".into(),
            name: "bash".into(),
        });
        app.apply_event(&ApiEvent::TurnStopped {
            session_id: "s1".into(),
            reason,
            message: "stopped".into(),
            provider_stop_reason: None,
        });
        let Some(crate::transcript::Item::Tool(call)) = app.transcript.items().first() else {
            panic!("no tool line");
        };
        assert!(call.executing);
        assert_eq!(call.state, ToolState::Failed(expected.to_string()), "{reason:?}");
    }
}

/// A closed connection the bridge is dialling again reads as a retry in
/// progress, and a retry that gave up reads as the failure it is.
#[test]
fn the_banner_follows_a_reconnect_from_retry_to_failure() {
    let mut app = app();
    app.disconnect("the harness connection closed");
    app.reconnecting();
    assert!(app.reconnecting);
    assert_eq!(app.banner.as_deref(), Some("reconnecting"));
    app.reconnect_failed("cannot reach /tmp/horon.sock".to_string());
    assert!(!app.reconnecting);
    assert!(app.disconnected);
    assert_eq!(app.banner.as_deref(), Some("cannot reach /tmp/horon.sock"));
}

/// A spinner that is on screen keeps turning without a turn in flight: the
/// banner while the bridge redials and a list still loading its rows both ask
/// the loop for frames, and an idle screen asks for none.
#[test]
fn a_reconnect_or_a_loading_list_keeps_the_spinner_turning() {
    use crate::overlays::picker::{Kind, Picker};
    let mut app = app();
    assert!(!app.animating());
    app.reconnecting = true;
    app.banner = Some("reconnecting".to_string());
    assert!(app.animating());
    // A banner cleared while the bridge still redials leaves no spinner.
    app.banner = None;
    assert!(!app.animating());
    app.reconnecting = false;
    app.picker = Some(Picker::loading(Kind::Sessions, "Sessions", "no sessions"));
    assert!(app.animating());
    app.picker = None;
    assert!(!app.animating());
}

#[test]
fn pickers_inherit_active_ui_language_and_localized_titles() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    app.session_id = Some("session_1".to_string());

    app.run_effort("");
    let picker = app.picker.as_ref().expect("effort picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "추론 강도");

    app.open_jobs();
    let picker = app.picker.as_ref().expect("jobs picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "작업");

    app.open_forks();
    let picker = app.picker.as_ref().expect("forks picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "세션 분기");

    app.open_skills();
    let picker = app.picker.as_ref().expect("skills picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "Skills");

    app.open_history_search();
    let picker = app.picker.as_ref().expect("history picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "입력 기록");

    app.run_swarm("");
    let picker = app.picker.as_ref().expect("swarm picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "Swarm");

    app.change_session(
        "resume",
        crate::i18n::ui(app.language, crate::i18n::UiKey::PickerTitleResume),
        "",
    );
    let picker = app.picker.as_ref().expect("resume picker");
    assert_eq!(picker.language(), horon_agent_tool_types::Language::Ko);
    assert_eq!(picker.title(), "세션 재개");
}

#[test]
fn status_words_and_approval_notices_follow_active_ui_language() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;

    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".into(),
        request_id: "r1".into(),
        action: "bash".into(),
        expires_at: None,
    });
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "r1".into(),
        approved: true,
        via: "tui".into(),
        resolved_by: "user".into(),
    });
    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["도구 호출 승인이 필요합니다", "tui에서 승인됨"]);

    app.session_status = Some("attached".into());
    let rendered = crate::statusline::render(
        &app.status_data(),
        &crate::statusline::Layout::default(),
        &crate::theme::Theme::default(),
        app.symbols,
        120,
    )
    .to_string();
    assert!(rendered.contains("연결됨"), "expected localized attached: {rendered}");

    app.session_status = Some("cancelled".into());
    let rendered = crate::statusline::render(
        &app.status_data(),
        &crate::statusline::Layout::default(),
        &crate::theme::Theme::default(),
        app.symbols,
        120,
    )
    .to_string();
    assert!(rendered.contains("취소됨"), "expected localized cancelled: {rendered}");
}
