//! Terminal app behavior under harness events.

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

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
        tool_call_id: None,
        summary: None,
        message_pending: false,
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

fn run(app: &mut App, line: &str) {
    app.input.insert_text(line);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

/// `/clear` empties the pane, not the conversation: the answer it took off the
/// screen is still the one `/copy` copies and `/note` notes, under its place.
#[test]
fn a_cleared_pane_leaves_its_messages_to_copy_and_note() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.session_id = Some("s1".to_string());
    app.notes = crate::notes::NoteStore::at(dir.path().join("notes.json"));
    app.transcript.push_user("question");
    app.transcript.push_assistant("see https://example.com/a");
    run(&mut app, "/clear");
    assert!(app.transcript.items().is_empty());

    run(&mut app, "/copy last");
    assert_eq!(
        app.take_copy().map(|copy| copy.text).as_deref(),
        Some("see https://example.com/a")
    );
    app.transcript.push_assistant("the next answer");
    run(&mut app, "/note add a1 check the link");
    run(&mut app, "/note add newest");
    let notes: Vec<String> = app
        .notes
        .notes("s1")
        .map(|(_, note)| format!("{} {}", note.address, note.text))
        .collect();
    assert!(notes.contains(&"a1 check the link".to_string()), "{notes:?}");
    assert!(notes.contains(&"a2 newest".to_string()), "{notes:?}");
}

/// A number the setting ignores is refused in the editor, with the range.
#[test]
fn the_settings_screen_refuses_a_number_out_of_its_range() {
    let mut app = app();
    app.open_settings();
    let press = |app: &mut App, code| app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    for character in "/max fps".chars() {
        press(&mut app, KeyCode::Char(character));
    }
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    for character in "99".chars() {
        press(&mut app, KeyCode::Char(character));
    }
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.take_setting_change(), None, "a value the setting ignores was saved");
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Enter);
    let change = app.take_setting_change().expect("the default is in range");
    assert_eq!(change.id, "motion.max_fps");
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
        tool_call_id: None,
        summary: None,
        message_pending: false,
    });
    // One decided here is said by the answer itself, not again by its echo.
    app.transcript
        .decide_request("r2", crate::transcript::Decision::Allowed);
    for (request_id, via) in [("r1", "tui"), ("r2", "api_client"), ("r3", "api_client")] {
        app.apply_event(&ApiEvent::ApprovalResolved {
            session_id: "s1".into(),
            request_id: request_id.into(),
            approved: true,
            via: via.into(),
            resolved_by: "user".into(),
        });
    }
    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        [
            "도구 호출 승인이 필요합니다",
            "tui에서 승인됨",
            "다른 클라이언트에서 승인됨"
        ]
    );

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

#[test]
fn empty_todos_opens_without_false_read_only_warning_and_nonempty_without_revision_warns() {
    let mut app = app();
    app.session_id = Some("s-empty-todos".into());
    app.open_todos();
    let has_readonly = app.transcript.items().iter().any(|item| {
        matches!(item, crate::transcript::Item::Notice(text) if text.contains("does not report a list revision"))
    });
    assert!(!has_readonly, "empty todo list must not falsely warn read-only");

    app.set_todos(
        "s-empty-todos",
        vec![horon_agent_sdk::todo::TodoItem {
            id: "t1".into(),
            content: "check".into(),
            status: "pending".into(),
            priority: "high".into(),
            ..Default::default()
        }],
        None,
    );
    app.open_todos();
    let has_readonly_now = app.transcript.items().iter().any(|item| {
        matches!(item, crate::transcript::Item::Notice(text) if text.contains("does not report a list revision"))
    });
    assert!(
        has_readonly_now,
        "non-empty todo list without revision must still warn read-only"
    );
}

#[test]
fn pending_status_label_and_turn_notices_localize_in_korean() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;

    app.show_prompt(crate::prompts::Prompt::approval("r1".into(), "bash".into()));
    assert_eq!(app.prompt_label(), Some("승인 필요"));
    app.take_prompt();

    app.open_queue();
    app.cancel_turn();
    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["턴 완료를 기다리는 메시지가 없습니다", "턴을 취소하는 중"]);
}

#[test]
fn tool_done_with_failure_verdict_and_no_error_marks_tool_failed_while_nonfailure_stays_done() {
    let mut app = app();
    let sid = "s-verdict".to_string();
    app.apply_event(&horon_agent_sdk::ApiEvent::ToolStart {
        session_id: sid.clone(),
        call_id: "c-fail".into(),
        name: "eval".into(),
    });
    app.apply_event(&horon_agent_sdk::ApiEvent::ToolDone {
        session_id: sid.clone(),
        call_id: "c-fail".into(),
        name: "eval".into(),
        output: "ZeroDivisionError: division by zero\n".into(),
        error: None,
        verdict: Some(horon_agent_tool_types::ToolVerdict::Failed),
    });
    app.apply_event(&horon_agent_sdk::ApiEvent::ToolStart {
        session_id: sid.clone(),
        call_id: "c-trunc".into(),
        name: "bash".into(),
    });
    app.apply_event(&horon_agent_sdk::ApiEvent::ToolDone {
        session_id: sid,
        call_id: "c-trunc".into(),
        name: "bash".into(),
        output: "partial output".into(),
        error: None,
        verdict: Some(horon_agent_tool_types::ToolVerdict::Truncated),
    });

    assert_eq!(
        app.transcript.tool_state("c-fail", "eval"),
        Some(ToolState::Failed("ZeroDivisionError: division by zero".into()))
    );
    assert_eq!(app.transcript.tool_state("c-trunc", "bash"), Some(ToolState::Done));
}

#[test]
fn fork_preview_and_session_notices_follow_active_ui_language() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    app.session_id = Some("s-main".into());

    app.open_forks();
    app.show_forks(vec![crate::sdk_bridge::ForkRow {
        boundary: "m-1".into(),
        label: "첫 질문".into(),
        detail: "#1".into(),
        message_text: "첫 질문".into(),
        kept: 2,
    }]);
    let preview = app
        .picker
        .as_ref()
        .and_then(|picker| picker.selected_row())
        .map(|row| row.preview.clone())
        .expect("fork row");
    assert_eq!(
        preview,
        vec![
            "이 기록된 메시지 이전 시점으로 분기합니다",
            "나: 첫 질문",
            "새 분기는 이 앞의 저장된 메시지 2건을 유지합니다",
            "원본 세션에는 모든 메시지가 그대로 남습니다",
        ]
    );

    app.attach_session(
        crate::sdk_bridge::AttachedSession {
            description: "socket · s-empty".to_string(),
            session_id: "s-empty".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: Vec::new(),
            title: None,
        },
        false,
    );
    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        ["저장된 세션에 메시지가 없습니다", "세션을 재개했습니다: s-empty"]
    );
}

#[test]
fn local_shell_effort_export_and_record_notices_localize_in_korean() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;

    app.submit("!");
    app.submit("/export");
    app.submit("/record stop");
    app.runtime_info(None, None, Some("high".into()), Some("high".into()));

    let messages: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) | crate::transcript::Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        messages,
        [
            "로컬 셸 명령 내용을 입력하세요: `!명령`은 출력을 남기고 실행하며, `!!명령`은 명령과 출력을 남기지 않고 실행합니다",
            "내보내기: 저장할 파일 경로를 지정하세요 (/export <경로>)",
            "실행 중인 녹화가 없습니다",
            "추론 강도를 high(으)로 설정했습니다",
        ]
    );
}

/// A turn that was running when the connection went either goes on, or the
/// client says that it stopped; an idle session and a finished turn say nothing.
#[test]
fn a_turn_cut_off_by_a_restart_goes_on_or_is_reported() {
    let back = |app: &mut App, history: serde_json::Value| {
        let session = crate::sdk_bridge::AttachedSession {
            description: "socket · s-re".to_string(),
            session_id: "s-re".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: serde_json::from_value(history).expect("history rows"),
            title: None,
        };
        app.disconnect("the harness connection closed");
        app.reconnected(session, None, false);
        app.nothing_goes_on();
        app.transcript.items().iter().any(
            |item| matches!(item, crate::transcript::Item::Warning(text) if text.contains("stopped with the server")),
        )
    };
    let question = serde_json::json!({"role": "user", "content": "do it"});
    let answer = serde_json::json!({"role": "assistant", "content": "done", "response_stats": {}});

    let mut app = app();
    assert!(!back(&mut app, serde_json::json!([question])), "nothing was running");
    app.pending_turn = true;
    assert!(
        !back(&mut app, serde_json::json!([question, answer])),
        "it ended meanwhile"
    );
    app.pending_turn = true;
    assert!(back(&mut app, serde_json::json!([question])));
    assert!(!app.pending_turn);

    app.going_on();
    assert!(app.pending_turn);
}

#[test]
fn reconnect_picker_empty_and_copy_notices_localize_in_korean() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;

    app.reconnected(
        crate::sdk_bridge::AttachedSession {
            description: "socket · s-re".to_string(),
            session_id: "s-re".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: Vec::new(),
            title: None,
        },
        None,
        true,
    );
    let last_notice = app
        .transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .expect("reconnect notice");
    assert_eq!(
        last_notice,
        "다시 연결되었습니다: 서버가 재시작되었고 저장된 내용이 없어 같은 디렉터리에서 새 세션을 시작했습니다"
    );

    app.open_archived_sessions();
    app.show_archived_sessions(Vec::new());
    use ratatui::buffer::CellWidth;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 14)).expect("terminal");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let buffer = terminal.backend().buffer();
    let rendered: String = (0..14)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0u16;
            while x < 80 {
                let sym = buffer[(x, y)].symbol();
                row.push_str(sym);
                x += sym.cell_width().max(1);
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("이 디렉터리에 보관된 세션이 없습니다"),
        "archived picker empty text must localize:\n{rendered}"
    );
}

#[test]
fn slash_command_after_keys_scroll_hold_reveals_new_output_and_localizes_notices() {
    use ratatui::buffer::CellWidth;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), rx);
    app.language = horon_agent_tool_types::Language::Ko;
    app.session_id = Some("s-scroll".to_string());

    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 16)).expect("terminal");
    let render_text = |terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>, app: &mut App| -> String {
        crate::draw(terminal, app).expect("draw");
        let buffer = terminal.backend().buffer();
        (0..16)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0u16;
                while x < 80 {
                    let sym = buffer[(x, y)].symbol();
                    row.push_str(sym);
                    x += sym.cell_width().max(1);
                }
                row
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // `/keys` is taller than the 16-row viewport, holding the view above the bottom.
    app.submit("/keys");
    let after_keys = render_text(&mut terminal, &mut app);
    assert!(
        after_keys.contains("단축키") || after_keys.contains("keys"),
        "{after_keys}"
    );

    // Running `/note` after `/keys` must reveal the new Korean notice instead of staying frozen on `/keys`.
    app.submit("/note");
    let after_note = render_text(&mut terminal, &mut app);
    assert!(
        after_note.contains("이 세션에 메모가 없습니다"),
        "new slash command output should be visible after /keys:\n{after_note}"
    );

    // `/copy last` with no answers and `/commit --cancel` with no review must both show Korean notices.
    app.submit("/copy last");
    let after_copy = render_text(&mut terminal, &mut app);
    assert!(after_copy.contains("복사: 아직 복사할 응답이 없습니다"), "{after_copy}");

    app.submit("/commit --cancel");
    let after_commit = render_text(&mut terminal, &mut app);
    assert!(
        after_commit.contains("열려 있는 커밋 검토가 없어 취소할 항목이 없습니다"),
        "{after_commit}"
    );

    // `Incoming::Exported` from the bridge must localize and scroll to show the notice.
    app.submit("/keys");
    let _ = render_text(&mut terminal, &mut app);
    tx.send(crate::sdk_bridge::Incoming::Exported("/tmp/report.html".to_string()))
        .expect("send exported");
    crate::loop_io::drain_events(&mut app);
    let after_export = render_text(&mut terminal, &mut app);
    assert!(
        after_export.contains("대화 기록을 /tmp/report.html에 내보냈습니다"),
        "export notice should localize and scroll into view:\n{after_export}"
    );
}

#[test]
fn timezone_effort_model_pin_and_artifact_localize_in_korean() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    app.session_id = Some("s-ko-local".to_string());
    app.provider = Some("demo".to_string());

    let (tz_rows, _) = crate::timezone::picker_rows_in(horon_agent_tool_types::Language::Ko);
    assert!(
        tz_rows[0].preview[0].starts_with("기기 시간대 따름: "),
        "{:?}",
        tz_rows[0].preview
    );
    assert!(
        tz_rows[0].preview[1].contains("감지할 수 없으면 UTC 사용"),
        "{:?}",
        tz_rows[0].preview
    );
    let seoul = tz_rows
        .iter()
        .find(|row| row.value == "Asia/Seoul")
        .expect("Asia/Seoul row");
    assert!(
        seoul.preview[0].starts_with("IANA 시간대: Asia/Seoul"),
        "{:?}",
        seoul.preview
    );
    assert!(seoul.preview[1].starts_with("현재 현지 시각: "), "{:?}", seoul.preview);

    app.submit("/effort");
    let effort_preview = app
        .picker
        .as_ref()
        .and_then(|picker| picker.selected_row())
        .map(|row| row.preview.clone())
        .expect("effort row");
    assert_eq!(effort_preview, vec!["응답 전 추론 없음"]);
    app.picker = None;

    app.submit("/effort turbo");
    assert!(app.transcript.items().iter().any(|item| matches!(
        item,
        crate::transcript::Item::Warning(text) if text.contains("알 수 없는 추론 강도 `turbo`")
    )));

    app.open_models();
    app.show_models(vec!["claude-test".to_string()], Some("claude-test".to_string()));
    let model_preview = app
        .picker
        .as_ref()
        .and_then(|picker| picker.selected_row())
        .map(|row| row.preview.clone())
        .expect("model row");
    assert_eq!(
        model_preview,
        vec![
            "모델: claude-test",
            "제공자: demo",
            "이 세션의 현재 모델입니다",
            "enter로 이 세션의 모델을 claude-test(으)로 바꿉니다",
        ]
    );
    app.picker = None;

    app.submit("/pin");
    app.submit("/pin");
    app.submit("/unpin");
    app.workspace_is_local = true;
    app.artifacts_dir = std::env::temp_dir().join("horon-tui-nonexistent-artifacts-test");
    app.submit("/artifact");
    app.submit("/artifact https://example.com");

    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(notices.contains(&"s-ko-local 세션을 고정했습니다"), "{notices:?}");
    assert!(
        notices.contains(&"s-ko-local은(는) 이미 고정되어 있습니다"),
        "{notices:?}"
    );
    assert!(notices.contains(&"s-ko-local 세션 고정을 해제했습니다"), "{notices:?}");
    assert!(
        notices.contains(&"아티팩트: 이 세션에 저장된 아티팩트가 없습니다"),
        "{notices:?}"
    );
    assert!(app.transcript.items().iter().any(|item| matches!(
        item,
        crate::transcript::Item::Warning(text) if text.contains("아티팩트: `https://example.com`은(는) 아티팩트 주소가 아닙니다")
    )));
}

#[test]
fn side_flag_boundary_settings_narrow_tabs_and_command_notices_localize_in_korean() {
    use ratatui::buffer::CellWidth;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), rx);
    app.language = horon_agent_tool_types::Language::Ko;
    app.session_id = Some("s-ko-pr1232".to_string());

    // `--at-all` must NOT be misparsed as `--at` with boundary `-all`.
    let action = app.submit("/side --at-all 캐시가 뭐였지?");
    assert!(
        matches!(
            action,
            Some(Action::SideQuestion { ref question, boundary: None, .. })
                if question == "--at-all 캐시가 뭐였지?"
        ),
        "expected literal question without boundary, got {action:?}"
    );
    app.side = None;

    app.submit("/side --at");
    assert!(app.transcript.items().iter().any(|item| matches!(
        item,
        crate::transcript::Item::Warning(text) if text.contains("곁가지 질문: --at 뒤에는 저장된 메시지 ID와 질문이 필요합니다")
    )));

    // `/settings` on a narrow 36x14 pane must keep both the active tab and `/search` query visible.
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(36, 14)).expect("terminal");
    let render_rows = |terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>, app: &mut App| -> Vec<String> {
        crate::draw(terminal, app).expect("draw");
        let buffer = terminal.backend().buffer();
        (0..14)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0u16;
                while x < 36 {
                    let sym = buffer[(x, y)].symbol();
                    row.push_str(sym);
                    x += sym.cell_width().max(1);
                }
                row
            })
            .collect()
    };

    app.submit("/settings");
    let tab_key = crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Tab, crossterm::event::KeyModifiers::NONE);
    for _ in 0..4 {
        let _ = app.on_key(tab_key);
    }
    let rows_tab5 = render_rows(&mut terminal, &mut app);
    assert!(
        rows_tab5[2].contains("메모리"),
        "narrow /settings tab bar must scroll active tab 메모리 into view:\n{}",
        rows_tab5.join("\n")
    );

    for ch in ['/', 'v', 'i', 'm'] {
        let _ = app.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char(ch),
            crossterm::event::KeyModifiers::NONE,
        ));
    }
    let rows_search = render_rows(&mut terminal, &mut app);
    assert!(
        rows_search[2].contains("/vim"),
        "narrow /settings tab bar must show /vim search query:\n{}",
        rows_search.join("\n")
    );
    let esc = crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Esc, crossterm::event::KeyModifiers::NONE);
    let _ = app.on_key(esc);
    let _ = app.on_key(esc);

    // Localized `/timezone`, `/session`, `/rename`, and bridge confirmations.
    app.submit("/timezone Asia/Seoul");
    app.submit("/session pin");
    app.submit("/rename");
    for msg in [
        crate::sdk_bridge::Incoming::ModelSet {
            name: "mock-strong".to_string(),
            unlisted: None,
        },
        crate::sdk_bridge::Incoming::ContextCleared,
        crate::sdk_bridge::Incoming::Compacted(horon_agent_sdk::HandoffCompaction::NothingToCover),
        crate::sdk_bridge::Incoming::Compacted(horon_agent_sdk::HandoffCompaction::Committed { covered: 10 }),
        crate::sdk_bridge::Incoming::SessionArchived(true),
        crate::sdk_bridge::Incoming::SessionArchived(false),
    ] {
        tx.send(msg).expect("send bridge event");
    }
    crate::loop_io::drain_events(&mut app);

    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        notices
            .iter()
            .any(|n| n.contains("시간대를 Asia/Seoul") && n.contains("직접 지정")),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"모델을 mock-strong(으)로 설정했습니다"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"모델 컨텍스트를 비웠습니다. 이전 대화는 저장된 기록에 그대로 남습니다"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"모델 컨텍스트가 변경되지 않았습니다: 압축할 메시지가 없습니다"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"모델 컨텍스트를 압축했습니다: 메시지 10건을 요약했습니다"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"세션을 보관했습니다. 복원하려면 /archived를 여세요"),
        "{notices:?}"
    );
    assert!(notices.contains(&"세션을 복원했습니다"), "{notices:?}");
    assert!(app.transcript.items().iter().any(|item| matches!(
        item,
        crate::transcript::Item::Warning(text) if text.contains("/session pin: 이 빌드에는 고정할 OAuth 계정이 없습니다")
    )));
    assert!(app.transcript.items().iter().any(|item| matches!(
        item,
        crate::transcript::Item::Warning(text) if text.contains("제어 문자가 없는 제목을 입력하세요: /rename <제목>")
    )));
}

#[test]
fn korean_voice_say_bare_thinking_retry_cancel_and_mcp_notices() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), rx);
    app.language = crate::i18n::Language::Ko;
    app.session_id = Some("session_ko2".to_string());

    // Bare `/voice say` must ask for text instead of falling through to usage.
    app.submit("/voice say");
    app.submit("/voice cancel");
    app.submit("/live stop");
    app.toggle_thinking();
    app.toggle_thinking();

    // Disconnected `/mcp` and `/retry` warnings in Korean.
    app.disconnected = true;
    app.submit("/mcp");
    app.submit("/retry");
    app.disconnected = false;

    // Pending-turn `/retry` warning, then `Incoming::RetryingTurn`, then standard cancellation.
    app.pending_turn = true;
    app.submit("/retry");
    app.pending_turn = false;
    tx.send(crate::sdk_bridge::Incoming::RetryingTurn).expect("send retry");
    crate::loop_io::drain_events(&mut app);
    app.apply_event(&horon_agent_sdk::api::ApiEvent::TurnStopped {
        session_id: "session_ko2".to_string(),
        reason: horon_agent_sdk::api::TurnStopReason::Interrupted,
        provider_stop_reason: None,
        message: "The turn was interrupted by a cancellation request.".to_string(),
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
    assert!(
        notices.contains(&"음성: /voice say 뒤에 읽을 텍스트를 입력하세요"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"음성: 취소했습니다. 작성 중인 입력은 그대로입니다"),
        "{notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("실시간 음성: 중지했습니다")),
        "{notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("이 세션에서 추론을 숨깁니다")),
        "{notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("이 세션에서 추론을 표시합니다")),
        "{notices:?}"
    );
    assert!(notices.contains(&"실패한 턴을 이어서 실행합니다"), "{notices:?}");
    assert!(notices.contains(&"취소 요청으로 턴이 중단되었습니다."), "{notices:?}");

    let warnings: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        warnings.contains(&"하네스 연결이 끊어져 MCP 서버를 조회할 수 없습니다"),
        "{warnings:?}"
    );
    assert!(
        warnings.contains(&"재시도: 하네스 연결이 끊어져 턴을 이어서 실행할 수 없습니다"),
        "{warnings:?}"
    );
    assert!(
        warnings.contains(&"재시도: 현재 턴이 실행 중이어서 이어서 실행할 실패한 턴이 없습니다"),
        "{warnings:?}"
    );
}

#[test]
fn korean_stats_jobs_fork_todo_queue_and_connection_notices() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), rx);
    app.language = crate::i18n::Language::Ko;

    // `/stats` formatting must preserve exact English wording and localize in Korean.
    let mut report = horon_agent_sdk::UsageReport {
        session_id: Some("s-stats".to_string()),
        ..Default::default()
    };
    report.totals.input = Some(1_234);
    report.totals.output = Some(56);
    report.totals.requests = 2;
    assert_eq!(
        crate::i18n::format_stats(crate::i18n::Language::En, &report),
        "Session token usage\nInput: 1,234\nOutput: 56\nCache read: unknown\nCache write: unknown\nRequests: 2\nEstimated cost: unknown"
    );
    tx.send(crate::sdk_bridge::Incoming::Stats(Box::new(report)))
        .expect("send stats");
    crate::loop_io::drain_events(&mut app);

    // Unattached `/fork` and `/todo`, empty dequeue, disconnected `/language reply` & model cycle.
    app.submit("/fork");
    app.submit("/todo");
    app.dequeue();
    app.disconnected = true;
    app.submit("/language reply ko");
    app.cycle_model(true);
    app.disconnected = false;
    app.cycle_model(true);

    // `/jobs` cancel accepted & refused, and `/todo` edit applied & stale refusal.
    app.session_id = Some("s-stats".to_string());
    app.job_cancelled("c1", true, None, Ok(Vec::new()));
    app.job_cancelled("c2", false, Some("final"), Ok(Vec::new()));
    app.todo_edit_reply("s-stats", true, None, Vec::new(), "r2".to_string(), ("t1", "completed"));
    app.todo_edit_reply(
        "s-stats",
        false,
        Some(horon_agent_sdk::todo::TodoEditRefusal::StaleRevision),
        Vec::new(),
        "r3".to_string(),
        ("t1", "completed"),
    );

    let notices: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        notices.contains(&"세션 토큰 사용량\n입력: 1,234\n출력: 56\n캐시 읽기: 알 수 없음\n캐시 쓰기: 알 수 없음\n요청 수: 2\n예상 비용: 알 수 없음"),
        "{notices:?}"
    );
    assert!(notices.contains(&"대기 중인 메시지가 없습니다"), "{notices:?}");
    assert!(
        notices.contains(&"백그라운드 작업 c1을(를) 취소하는 중입니다"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"백그라운드 작업 c2을(를) 취소하지 못했습니다: 작업이 이미 끝났습니다"),
        "{notices:?}"
    );
    assert!(
        notices.contains(&"할 일: t1 상태를 완료(으)로 변경했습니다"),
        "{notices:?}"
    );

    let warnings: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(warnings.contains(&"분기할 세션이 없습니다"), "{warnings:?}");
    assert!(warnings.contains(&"할 일: 연결된 세션이 없습니다"), "{warnings:?}");
    assert!(
        warnings.contains(&"응답 언어를 변경하려면 데몬에 연결되어 있어야 합니다."),
        "{warnings:?}"
    );
    assert!(
        warnings.contains(&"하네스 연결이 끊어져 모델을 변경할 수 없습니다"),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("models.shortlist가 비어 있습니다")),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("서버에서 목록이 변경되어 t1")),
        "{warnings:?}"
    );
}

#[test]
fn session_info_git_refusals_and_runtime_notices_localize_and_preserve_english() {
    use crate::sdk_bridge::{
        PackageOutcome, SessionFileStatus, SessionInfoReport, SessionListingInfo, SessionMessageCounts,
        SessionMessagesInfo, SessionUsageInfo,
    };

    let sample = SessionInfoReport {
        session_id: "s-info".to_string(),
        file: SessionFileStatus::NotYetWritten("/tmp/s-info/events.jsonl".to_string()),
        listing: SessionListingInfo::Found {
            title: Some("세션 제목".to_string()),
            working_dir: Some("/tmp/ws".to_string()),
            status: "attached".to_string(),
        },
        server: "horon-agent 0.1.0".to_string(),
        provider: Some("mock".to_string()),
        model: Some("mock-fast".to_string()),
        serving_model: None,
        effort: None,
        auth_method: None,
        messages: SessionMessagesInfo::Counts(SessionMessageCounts {
            user: 2,
            assistant: 2,
            tool_calls: 1,
            total: 5,
        }),
        usage: SessionUsageInfo::Report(Box::default()),
    };

    // Exact English formatting stays unchanged byte for byte.
    let en = crate::i18n::format_session_info(crate::i18n::Language::En, &sample);
    assert!(
        en.contains("ID: s-info\nFile: /tmp/s-info/events.jsonl (not on disk yet; written after the first message)\nTitle: 세션 제목\nFolder: /tmp/ws\nStatus: attached\nServer: horon-agent 0.1.0\n\nProvider\nName: mock\nModel: mock-fast\nEffort: unknown\nCredential: unknown\n\nMessages\nUser: 2\nAssistant: 2\nTool calls: 1\nTotal: 5\n\nTokens\nInput: unknown"),
        "{en}"
    );
    assert_eq!(
        crate::i18n::format_git_refusal(crate::i18n::Language::En, &crate::git_review::Refusal::NothingStaged),
        "nothing is staged, so there is nothing to review or commit"
    );

    // Korean mode localizes `/session`, `/commit` refusals, package outcomes, updates, and queue/job notices.
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), rx);
    app.language = crate::i18n::Language::Ko;
    app.workspace_is_local = true;
    app.workspace_known = true;
    app.session_id = Some("s-info".to_string());

    tx.send(crate::sdk_bridge::Incoming::SessionInfo(Box::new(sample)))
        .expect("send session info");
    crate::loop_io::drain_events(&mut app);
    let info = app.info.as_ref().expect("/session overlay opened");
    let body = info.text();
    assert!(
        body.contains("파일: /tmp/s-info/events.jsonl (아직 디스크에 기록되지 않음"),
        "{body}"
    );
    assert!(
        body.contains("제목: 세션 제목\n폴더: /tmp/ws\n상태: attached"),
        "{body}"
    );
    assert!(
        body.contains("공급자\n이름: mock\n모델: mock-fast\n추론 강도: 알 수 없음"),
        "{body}"
    );
    assert!(
        body.contains("메시지\n사용자: 2\n어시스턴트: 2\n도구 호출: 1\n합계: 5"),
        "{body}"
    );
    assert!(body.contains("토큰\n입력: 알 수 없음"), "{body}");

    app.package_command(PackageOutcome {
        display: "/pkg".to_string(),
        text: Some("   ".to_string()),
        output: None,
    });
    app.package_command(PackageOutcome {
        display: "/pkg-exec".to_string(),
        text: None,
        output: Some(String::new()),
    });
    app.finish_update(crate::commands::update::Outcome {
        ok: false,
        lines: Vec::new(),
    });
    assert_eq!(
        crate::i18n::format_git_refusal(crate::i18n::Language::Ko, &crate::git_review::Refusal::NothingStaged),
        "스테이징된 변경이 없어 검토하거나 커밋할 내용이 없습니다"
    );
    assert_eq!(
        crate::i18n::format_queued_cannot_send(crate::i18n::Language::Ko, 3),
        "대기 중인 메시지 3건을 보낼 수 없습니다"
    );

    let warnings: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        warnings.contains(&"`/pkg` 확장 결과가 비어 있어 아무것도 보내지 않았습니다"),
        "{warnings:?}"
    );
    assert!(
        warnings.contains(&"업데이트에 실패했으며 출력이 없습니다. ~/.horon/logs를 확인하세요"),
        "{warnings:?}"
    );

    assert_eq!(
        app.submit("/export --html /tmp/out.html"),
        Some(Action::Export("/tmp/out.html".to_string()))
    );
    assert_eq!(app.submit("/export --html"), None);
    assert_eq!(app.submit("/export --unknown /tmp/bad.html"), None);
    app.retry_refused(
        "could not continue the failed turn: the last turn ended as `user_cancelled`, which retrying would not change; nothing was started",
    );
    let latest_warnings: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        latest_warnings.contains(
            &"실패한 턴을 이어갈 수 없습니다: 마지막 턴이 `user_cancelled` 상태로 끝나 재시도해도 달라지지 않습니다. 새로 시작하지 않았습니다"
        ),
        "{latest_warnings:?}"
    );
}
