//! Prompts: the queue behind the one on screen, the hints a prompt shows, what
//! each key answers, and the line the transcript keeps afterwards.
//!
//! Kept out of `app.rs` and `prompts.rs` for the size budget. Every test drives
//! the whole app, because the queue only exists there: `Prompt` alone answers
//! one decision and knows nothing about the next.

use std::sync::mpsc;

use crate::app::{Action, App};
use crate::sdk_bridge::Incoming;
use crate::transcript::Item;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::api::ApiEvent;
use horon_agent_tool_types::{AskOption, AskQuestion};

fn app() -> App {
    let (_sender, receiver) = mpsc::channel::<Incoming>();
    App::new("socket · session".to_string(), receiver)
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn esc() -> KeyEvent {
    key(KeyCode::Esc)
}

fn done(session: &str) -> ApiEvent {
    ApiEvent::TurnDone {
        session_id: session.to_string(),
        pending_soft_interrupts: None,
        message_pending: false,
    }
}

fn approval_pending(request: &str, action: &str) -> ApiEvent {
    ApiEvent::ApprovalPending {
        session_id: "s1".to_string(),
        request_id: request.to_string(),
        action: action.to_string(),
        expires_at: None,
        tool_call_id: None,
        summary: None,
        message_pending: false,
    }
}

fn tool_start(call: &str, name: &str) -> ApiEvent {
    ApiEvent::ToolStart {
        session_id: "s1".to_string(),
        call_id: call.to_string(),
        name: name.to_string(),
    }
}

fn tool_input(call: &str, delta: &str) -> ApiEvent {
    ApiEvent::ToolInputDelta {
        session_id: "s1".to_string(),
        call_id: call.to_string(),
        delta: delta.to_string(),
    }
}

fn question(id: &str, multi: bool, options: &[&str]) -> AskQuestion {
    AskQuestion {
        id: Some(id.to_string()),
        question: "Which one?".to_string(),
        header: None,
        options: options
            .iter()
            .map(|label| AskOption {
                label: (*label).to_string(),
                description: None,
            })
            .collect(),
        recommended: None,
        multi,
    }
}

/// The last line the transcript holds, as text, whichever kind it is.
fn last_line(app: &App) -> String {
    match app.transcript.items().last() {
        Some(Item::Notice(text)) | Some(Item::Warning(text)) => text.clone(),
        Some(Item::User(text)) | Some(Item::Queued(text)) => text.clone(),
        other => format!("{other:?}"),
    }
}

/// Every line of the drawn prompt block, joined, for a text search.
fn drawn(app: &App) -> String {
    app.prompt_lines().join("\n")
}

fn approval_for(request: &str, call: &str, summary: Option<&str>) -> ApiEvent {
    ApiEvent::ApprovalPending {
        session_id: "s1".to_string(),
        request_id: request.to_string(),
        action: "bash".to_string(),
        expires_at: None,
        tool_call_id: Some(call.to_string()),
        summary: summary.map(str::to_string),
        message_pending: false,
    }
}

/// Parallel calls of one tool ask in any order, and a call `toolbox` makes has
/// no line of its own: each prompt still shows what its own answer lets run.
#[test]
fn a_prompt_shows_the_command_of_the_call_its_event_names() {
    let mut app = app();
    app.pending_turn = true;
    for (call, name, input) in [
        ("c1", "bash", r#"{"command":"echo first"}"#),
        ("c2", "bash", r#"{"command":"echo second"}"#),
        ("c3", "toolbox", r#"{"action":"run","tool":"bash"}"#),
    ] {
        app.apply_event(&tool_start(call, name));
        app.apply_event(&tool_input(call, input));
    }
    app.apply_event(&approval_for("r2", "c2", None));
    app.apply_event(&approval_for("r1", "c1", None));
    app.apply_event(&approval_for("r3", "c3", Some("echo\ninside")));
    app.apply_event(&approval_pending("r4", "bash"));

    for (request, command) in [("r2", "echo second"), ("r1", "echo first"), ("r3", "echo inside")] {
        assert!(drawn(&app).contains(&format!("bash: {command}")), "{}", drawn(&app));
        let Some(Action::Approval { request_id, .. }) = app.on_key(key(KeyCode::Char('n'))) else {
            panic!("`n` did not answer {request}");
        };
        assert_eq!(request_id, request);
    }
    // An older daemon names no call: two candidates are left unnamed.
    assert!(!drawn(&app).contains("echo"), "{}", drawn(&app));
}

#[test]
fn two_approvals_wait_their_turn_and_the_second_never_hides_the_first() {
    let mut app = app();
    app.pending_turn = true;
    app.apply_event(&approval_pending("r1", "bash"));
    app.apply_event(&approval_pending("r2", "write"));

    assert!(
        drawn(&app).contains("bash"),
        "the first approval is not the one on screen:\n{}",
        drawn(&app)
    );
    assert!(
        drawn(&app).contains("1 more prompt waiting"),
        "the queued approval is not counted:\n{}",
        drawn(&app)
    );
    assert_eq!(app.waiting_prompts.len(), 1);

    let first = app.on_key(key(KeyCode::Char('y')));
    assert_eq!(
        first,
        Some(Action::Approval {
            request_id: "r1".to_string(),
            approved: true,
            always: false,
        }),
        "the first answer did not settle the first request"
    );
    assert!(
        drawn(&app).contains("write"),
        "the queued approval did not come forward:\n{}",
        drawn(&app)
    );
    assert!(
        !drawn(&app).contains("more prompt"),
        "the count still claims a waiting prompt:\n{}",
        drawn(&app)
    );

    let second = app.on_key(key(KeyCode::Char('n')));
    assert_eq!(
        second,
        Some(Action::Approval {
            request_id: "r2".to_string(),
            approved: false,
            always: false,
        }),
        "the second answer did not settle the second request"
    );
    assert!(app.prompt.is_none());
    assert!(app.waiting_prompts.is_empty());
}

/// The refusal the approval gate writes into the tool line, request id and all.
fn refusal(request: &str) -> String {
    format!(
        "Tool 'bash' needs approval before it runs: bash runs a process or reaches the network in write \
         mode. Request {request} is queued; answer it through the approval surface. Nothing was executed."
    )
}

/// A refused call: its line carries the argument summary and the request id.
fn refused_call(app: &mut App, call: &str, command: &str, request: &str) {
    app.apply_event(&tool_start(call, "bash"));
    app.apply_event(&tool_input(call, &format!(r#"{{"command":"{command}"}}"#)));
    app.apply_event(&ApiEvent::ToolDone {
        session_id: "s1".to_string(),
        call_id: call.to_string(),
        name: "bash".to_string(),
        output: String::new(),
        error: Some(refusal(request)),
        verdict: None,
    });
}

#[test]
fn an_unrelated_line_of_the_same_tool_is_never_paired_with_a_later_approval() {
    // The verifier's repro: a call that ran without a prompt (auto-approved)
    // and a refused call whose request was answered in an earlier turn. Both
    // lines are `bash`, and the later decision is about neither of them.
    let mut earlier = app();
    earlier.apply_event(&tool_start("c1", "bash"));
    earlier.apply_event(&tool_input("c1", r#"{"command":"sleep 2; ls -la"}"#));
    earlier.apply_event(&ApiEvent::ToolDone {
        session_id: "s1".to_string(),
        call_id: "c1".to_string(),
        name: "bash".to_string(),
        output: "ran without a prompt".to_string(),
        error: None,
        verdict: None,
    });
    refused_call(&mut earlier, "c2", "echo old", "r_old");
    earlier.apply_event(&approval_pending("r_old", "bash"));
    earlier.on_key(key(KeyCode::Char('y')));
    earlier.apply_event(&done("s1"));

    // A later turn asks about two different calls of the same tool.
    refused_call(&mut earlier, "c3", "ls", "r_new1");
    refused_call(&mut earlier, "c4", "sleep 1; pwd", "r_new2");
    earlier.apply_event(&approval_pending("r_new1", "bash"));
    let lines = drawn(&earlier);
    assert!(
        lines.contains("bash: ls"),
        "the prompt did not name its own call:\n{lines}"
    );
    assert!(
        !lines.contains("sleep 2; ls -la"),
        "the prompt showed an earlier turn's command:\n{lines}"
    );
    assert!(
        !lines.contains("echo old"),
        "the prompt showed a call that was already answered:\n{lines}"
    );

    // A request that no line names is about the call it holds, which is still
    // running. With two running calls either could be it, so neither is shown.
    let mut held = app();
    held.apply_event(&tool_start("c1", "bash"));
    held.apply_event(&tool_input("c1", r#"{"command":"sleep 2; ls -la"}"#));
    held.apply_event(&approval_pending("r_held", "bash"));
    assert_eq!(held.prompt_lines()[0], "! approval needed: bash: sleep 2; ls -la");

    let mut either = app();
    either.apply_event(&tool_start("c1", "bash"));
    either.apply_event(&tool_start("c2", "bash"));
    either.apply_event(&approval_pending("r_either", "bash"));
    assert_eq!(either.prompt_lines()[0], "! approval needed: bash");
}

#[test]
fn a_prompt_leaves_the_keys_to_a_draft_until_the_typing_pauses() {
    let mut app = app();
    app.pending_turn = true;
    app.on_key(key(KeyCode::Char('m')));
    app.apply_event(&approval_pending("r1", "bash"));
    assert_eq!(app.on_key(key(KeyCode::Char('y'))), None);
    assert_eq!(app.input.text(), "my");

    // The draft rested: the same key answers now.
    app.typed_at = None;
    assert!(matches!(
        app.on_key(key(KeyCode::Char('y'))),
        Some(Action::Approval { approved: true, .. })
    ));
    assert_eq!(app.input.text(), "my");
}

#[test]
fn escape_answers_a_parked_approval_with_a_denial() {
    let mut app = app();
    app.pending_turn = true;
    app.apply_event(&approval_pending("r1", "bash"));

    let answer = app.on_key(esc());
    assert_eq!(
        answer,
        Some(Action::Approval {
            request_id: "r1".to_string(),
            approved: false,
            always: false,
        }),
        "escape left the approval parked"
    );
    assert!(app.prompt.is_none());
    assert!(
        last_line(&app).contains("you denied bash"),
        "no denial line was written: {}",
        last_line(&app)
    );
}

#[test]
fn an_ask_walks_to_the_second_question_and_leaves_a_line_when_it_finishes() {
    let mut app = app();
    app.apply_event(&ApiEvent::AskRequested {
        session_id: "s1".to_string(),
        ask_id: "a1".to_string(),
        questions: vec![
            question("first", false, &["one", "two"]),
            question("second", true, &["three", "four"]),
        ],
    });

    assert!(
        drawn(&app).contains("(1/2)"),
        "the first question is not the one on screen:\n{}",
        drawn(&app)
    );
    assert_eq!(app.on_key(key(KeyCode::Char('2'))), None);
    assert!(
        drawn(&app).contains("(2/2)"),
        "the second question did not come up:\n{}",
        drawn(&app)
    );
    // Enter without a choice keeps the question: nothing was selected.
    assert_eq!(app.on_key(key(KeyCode::Enter)), None);

    assert_eq!(app.on_key(key(KeyCode::Char('1'))), None);
    let answer = app.on_key(key(KeyCode::Enter));
    match answer {
        Some(Action::Ask { ask_id, answers }) => {
            assert_eq!(ask_id, "a1");
            assert_eq!(answers.len(), 2);
            assert_eq!(answers[0].selected, vec!["two".to_string()]);
            assert_eq!(answers[1].selected, vec!["three".to_string()]);
        }
        other => panic!("the ask did not finish: {other:?}"),
    }
    assert!(app.prompt.is_none());
    assert!(
        last_line(&app).contains("you answered the ask tool (2 answers)"),
        "the ask confirmation line is missing: {}",
        last_line(&app)
    );
}

/// A provider switch goes ahead by itself, so its countdown is never hidden
/// behind another decision, Esc refuses it, and the switch takes it down.
#[test]
fn a_failover_countdown_comes_first_and_esc_refuses_it() {
    let countdown = || ApiEvent::AskRequested {
        session_id: "s1".to_string(),
        ask_id: "failover_1".to_string(),
        questions: vec![question("switch", false, &["Resend now", "Do not resend"])],
    };
    let mut app = app();
    app.apply_event(&approval_pending("r1", "bash"));
    app.apply_event(&countdown());
    assert!(drawn(&app).contains("Do not resend"), "{}", drawn(&app));
    match app.on_key(esc()) {
        Some(Action::Ask { answers, .. }) => assert_eq!(answers[0].selected, ["Do not resend"]),
        other => panic!("Esc did not refuse the switch: {other:?}"),
    }

    app.apply_event(&countdown());
    app.apply_event(&ApiEvent::FailoverSwitched {
        session_id: "s1".to_string(),
        chain_id: "c1".to_string(),
        from: "main:a".to_string(),
        to: "spare:b".to_string(),
        reason: "HTTP 503".to_string(),
        attempt: 1,
        max: 1,
    });
    assert!(!drawn(&app).contains("Do not resend"), "{}", drawn(&app));
    assert!(last_line(&app).contains("resent to spare:b"), "{}", last_line(&app));
}

#[test]
fn korean_disconnect_withdraw_and_cli_switch_help_stay_consistent() {
    let mut ko = app();
    ko.language = crate::i18n::Language::Ko;
    ko.apply_event(&approval_pending("r1", "bash"));
    ko.disconnect("the harness connection closed");
    assert_eq!(ko.banner.as_deref(), Some("하네스 연결이 닫혔습니다"));
    assert_eq!(last_line(&ko), "연결이 끊어졌습니다. 요청 1건 철회됨");

    let mut ko_cancel = app();
    ko_cancel.language = crate::i18n::Language::Ko;
    ko_cancel.apply_event(&approval_pending("r2", "bash"));
    ko_cancel.withdraw_prompts("the turn was cancelled");
    assert_eq!(last_line(&ko_cancel), "턴이 취소되었습니다. 요청 1건 철회됨");

    let mut ko_ask = app();
    ko_ask.language = crate::i18n::Language::Ko;
    ko_ask.apply_event(&ApiEvent::AskRequested {
        session_id: "s1".to_string(),
        ask_id: "a1".to_string(),
        questions: vec![question("q1", false, &["yes", "no"])],
    });
    ko_ask.apply_event(&done("s1"));
    assert_eq!(last_line(&ko_ask), "턴이 끝났습니다. 질문 1건 철회됨");

    let mut en = app();
    en.language = crate::i18n::Language::En;
    en.apply_event(&approval_pending("r3", "bash"));
    en.disconnect("the harness connection closed");
    assert_eq!(en.banner.as_deref(), Some("the harness connection closed"));
    assert_eq!(last_line(&en), "the connection was lost; 1 prompt withdrawn");

    assert!(
        crate::help::USAGE.contains("/switch [name] switch the model, or pick one from the list (same as /model)"),
        "{}",
        crate::help::USAGE
    );
    assert!(
        !crate::help::USAGE.contains("move to another stored session"),
        "{}",
        crate::help::USAGE
    );
}

#[test]
fn mcp_report_and_note_prefix_localize_without_changing_english() {
    use crate::i18n::{Language, format_mcp_report};
    use crate::sdk_bridge::{McpProbeReport, McpReport, McpServerRow};

    let empty = McpReport::List {
        servers: Vec::new(),
        unusable: Vec::new(),
    };
    assert_eq!(
        format_mcp_report(Language::En, &empty),
        "Trusted MCP servers\nNo servers in the trusted configuration."
    );
    assert_eq!(
        format_mcp_report(Language::Ko, &empty),
        "신뢰된 MCP 서버\n신뢰된 설정에 등록된 서버가 없습니다."
    );

    let row = |connection: Option<&str>| McpServerRow {
        name: "docs".to_string(),
        transport: "stdio".to_string(),
        enabled: true,
        connection: connection.map(str::to_string),
    };
    let populated = McpReport::List {
        servers: vec![row(None)],
        unusable: vec![("/w/mcp.json".to_string(), "trailing comma".to_string())],
    };
    assert_eq!(
        format_mcp_report(Language::En, &populated),
        "Trusted MCP servers\ndocs · stdio · enabled\nnot used: /w/mcp.json: trailing comma"
    );
    assert_eq!(
        format_mcp_report(Language::Ko, &populated),
        "신뢰된 MCP 서버\ndocs · stdio · 활성\n쓰지 않음: /w/mcp.json: trailing comma"
    );

    let connections = McpReport::List {
        servers: vec![
            row(Some("connected")),
            row(Some("connecting")),
            row(Some("failed")),
            McpServerRow {
                name: "off".to_string(),
                transport: "stdio".to_string(),
                enabled: false,
                connection: Some("connected".to_string()),
            },
        ],
        unusable: Vec::new(),
    };
    assert_eq!(
        format_mcp_report(Language::En, &connections),
        "Trusted MCP servers\ndocs · stdio · connected\ndocs · stdio · connecting\ndocs · stdio · not connected; /mcp probe docs says why\noff · stdio · disabled"
    );
    assert_eq!(
        format_mcp_report(Language::Ko, &connections),
        "신뢰된 MCP 서버\ndocs · stdio · 연결됨\ndocs · stdio · 연결 중\ndocs · stdio · 연결 안 됨, 이유는 /mcp probe docs\noff · stdio · 비활성"
    );

    let probe = McpReport::Probe(Box::new(McpProbeReport {
        server: "docs".to_string(),
        transport: "stdio".to_string(),
        tools: true,
        tool_count: 3,
        resources: false,
        prompts: true,
    }));
    assert_eq!(
        format_mcp_report(Language::En, &probe),
        "MCP probe connected: docs\nTransport: stdio\nTools: true (3 available)\nResources: false\nPrompts: true"
    );
    assert_eq!(
        format_mcp_report(Language::Ko, &probe),
        "MCP 연결 확인됨: docs\n전송 방식: stdio\n도구: true (3개 사용 가능)\n리소스: false\n프롬프트: true"
    );

    let mut ko_app = app();
    ko_app.language = Language::Ko;
    let ko_look = crate::item_lines::Look::new(&ko_app, 80);
    let ko_note = crate::item_lines::note("한글 메모", &ko_look);
    assert_eq!(ko_note.line().spans[0].content.as_ref(), "메모: ");
    assert_eq!(ko_note.indent(), 6);

    let mut en_app = app();
    en_app.language = Language::En;
    let en_look = crate::item_lines::Look::new(&en_app, 80);
    let en_note = crate::item_lines::note("english note", &en_look);
    assert_eq!(en_note.line().spans[0].content.as_ref(), "note: ");
    assert_eq!(en_note.indent(), 6);
}

#[test]
fn shortlist_todo_failover_language_and_models_empty_localize_without_changing_english() {
    use crate::i18n::{Language, SessionKey, session};

    let mut ko_app = app();
    ko_app.language = Language::Ko;
    ko_app.apply_model_shortlist(&["".to_string(), "m1".to_string(), "m1".to_string()]);
    assert!(
        last_line(&ko_app).contains("`m1`이 중복되어"),
        "expected Korean duplicate shortlist warning: {}",
        last_line(&ko_app)
    );

    ko_app.open_models();
    ko_app.show_models(Vec::new(), None);
    let backend = ratatui::backend::TestBackend::new(80, 24);
    let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
    crate::draw(&mut terminal, &mut ko_app).expect("draw");
    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            rendered.push_str(sym);
            x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
        }
        rendered.push('\n');
    }
    assert!(
        rendered.contains("하네스가 보고한 모델이 없습니다"),
        "expected Korean empty models picker:\n{rendered}"
    );
    ko_app.on_key(esc());

    ko_app.run_language("ui ko");
    assert_eq!(last_line(&ko_app), "언어: ko · 한국어 (직접 지정)");

    ko_app.failover_switched("main:a", "spare:b", "HTTP 503");
    assert!(
        last_line(&ko_app).contains("main:a이 요청을 처리하지 못해 (HTTP 503) spare:b"),
        "expected Korean failover notice: {}",
        last_line(&ko_app)
    );

    let mut en_app = app();
    en_app.language = Language::En;
    en_app.run_language("ui en");
    assert_eq!(last_line(&en_app), "language: en · English (user)");

    en_app.failover_switched("main:a", "spare:b", "HTTP 503");
    assert_eq!(
        last_line(&en_app),
        "main:a could not serve the prompt (HTTP 503); it was resent to spare:b, which the session uses from now on"
    );

    assert_eq!(
        session(Language::En, SessionKey::TodoNotAttached),
        "todo: not attached to a session"
    );
    assert_eq!(
        session(Language::Ko, SessionKey::TodoNotAttached),
        "할 일: 연결된 세션이 없습니다"
    );
    assert_eq!(
        session(Language::En, SessionKey::MouseReleaseRefused),
        "mouse: the terminal did not take the release sequence"
    );
    assert_eq!(
        session(Language::Ko, SessionKey::MouseReleaseRefused),
        "마우스: 터미널이 마우스 해제 시퀀스를 받아들이지 않았습니다"
    );
    assert_eq!(
        session(Language::En, SessionKey::SettingsDaemonMemoryUnsupported),
        "This daemon does not support editing the selected memory setting."
    );
    assert_eq!(
        session(Language::Ko, SessionKey::SettingsDaemonMemoryUnsupported),
        "이 데몬은 선택한 메모리 설정 편집을 지원하지 않습니다."
    );
    assert_eq!(
        session(Language::En, SessionKey::LiveFallbackTextActive),
        "live voice: {reason}; text session stays active"
    );
    assert_eq!(
        session(Language::Ko, SessionKey::LiveFallbackTextActive),
        "실시간 음성: {reason}. 텍스트 세션은 그대로 유지됩니다"
    );
}
