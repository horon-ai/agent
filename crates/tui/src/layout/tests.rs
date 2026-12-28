//! The frame as the reader sees it: the boxed dock, its fallback, the cards and
//! the popup, drawn through a test backend.

use std::sync::mpsc;

use horon_agent_sdk::api::ApiEvent;
use horon_agent_tool_types::{AskOption, AskQuestion};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::App;
use crate::sdk_bridge::Incoming;
use crate::theme::SymbolPreset;

fn app() -> App {
    let (_sender, receiver) = mpsc::channel::<Incoming>();
    let mut app = App::new("socket".to_string(), receiver);
    app.model = Some("gpt-test".to_string());
    app.reasoning_effort = Some("high".to_string());
    app
}

/// The screen as one string per row, and where the caret is.
fn screen(app: &mut App, width: u16, height: u16) -> (Vec<String>, (u16, u16)) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    crate::draw(&mut terminal, app).expect("draw");
    let cursor = terminal.get_cursor_position().expect("cursor");
    let buffer = terminal.backend().buffer();
    let rows = (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>())
        .collect();
    (rows, (cursor.x, cursor.y))
}

fn column_of(row: &str, needle: &str) -> u16 {
    let byte = row
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} is not in {row:?}"));
    u16::try_from(row[..byte].chars().count()).expect("column")
}

#[test]
fn the_boxed_dock_carries_the_status_in_its_top_border() {
    let mut app = app();
    app.input.insert_text("hello");
    let (rows, cursor) = screen(&mut app, 80, 24);

    let top = rows.iter().position(|row| row.contains("idle · ")).expect("status row");
    assert!(rows[top].starts_with("╭─ idle · gpt-test · "), "{:?}", rows[top]);
    assert!(rows[top].ends_with("─╮"), "{:?}", rows[top]);
    assert!(rows[top + 1].starts_with("│ ❯ hello"), "{:?}", rows[top + 1]);
    assert!(rows[top + 2].starts_with('╰') && rows[top + 2].ends_with("╯"));
    assert!(rows[top + 2].contains("enter send"), "{:?}", rows[top + 2]);
    assert!(rows[top + 2].contains("/ commands"), "{:?}", rows[top + 2]);
    // The caret sits after the draft, inside the box.
    assert_eq!(cursor, (9, u16::try_from(top + 1).expect("row")));
}

#[test]
fn a_terminal_of_13_rows_or_39_columns_gets_the_frameless_dock() {
    for (width, height) in [(80, 13), (39, 24)] {
        let mut app = app();
        let (rows, cursor) = screen(&mut app, width, height);
        let last = usize::from(height) - 1;
        assert!(rows.iter().all(|row| !row.contains('╭')), "{width}x{height}: {rows:#?}");
        assert!(rows[last - 1].starts_with("idle · gpt-test"), "{:?}", rows[last - 1]);
        assert!(rows[last].starts_with("❯ "), "{:?}", rows[last]);
        // The caret is on the first draft column, right after the marker.
        assert_eq!(cursor, (2, u16::try_from(last).expect("row")), "{width}x{height}");
    }
}

#[test]
fn a_click_on_a_draft_cell_picks_the_same_character_in_both_forms() {
    for (width, height) in [(80, 24), (80, 13)] {
        let mut app = app();
        app.input.insert_text("abcdef");
        let (rows, _) = screen(&mut app, width, height);
        let row = rows.iter().position(|row| row.contains("abcdef")).expect("draft row");
        let column = column_of(&rows[row], "abcdef") + 2;
        assert!(app.input.place_caret(column, u16::try_from(row).expect("row")));
        app.input.insert('X');
        assert_eq!(app.input.text(), "abXcdef", "{width}x{height}");
    }
}

#[test]
fn a_draft_taller_than_the_box_says_how_many_rows_are_above() {
    let mut app = app();
    app.input.insert_text(&"line\n".repeat(11));
    let (rows, _) = screen(&mut app, 80, 24);
    let top = rows
        .iter()
        .position(|row| row.starts_with("╭─ ↑ "))
        .expect("top border");
    assert!(rows[top].contains("more above"), "{:?}", rows[top]);
}

fn tool_start(call: &str) -> ApiEvent {
    ApiEvent::ToolStart {
        session_id: "s1".to_string(),
        call_id: call.to_string(),
        name: "bash".to_string(),
    }
}

fn refused_call(app: &mut App, command: &str, request: &str) {
    app.apply_event(&tool_start("c1"));
    app.apply_event(&ApiEvent::ToolInputDelta {
        session_id: "s1".to_string(),
        call_id: "c1".to_string(),
        delta: format!(r#"{{"command":"{command}"}}"#),
    });
    app.apply_event(&ApiEvent::ToolDone {
        session_id: "s1".to_string(),
        call_id: "c1".to_string(),
        name: "bash".to_string(),
        output: String::new(),
        error: Some(format!(
            "Tool 'bash' needs approval before it runs: bash runs a process. Request {request} is queued; \
             answer it through the approval surface. Nothing was executed."
        )),
        verdict: None,
    });
    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".to_string(),
        request_id: request.to_string(),
        action: "bash".to_string(),
        expires_at: None,
        tool_call_id: None,
        summary: None,
        message_pending: false,
    });
}

#[test]
fn the_approval_card_shows_the_whole_command_and_its_keys() {
    let mut app = app();
    let command = "cargo build --release && cargo test --workspace -- --nocapture && echo done-with-everything";
    refused_call(&mut app, command, "r1");
    let (rows, _) = screen(&mut app, 60, 20);
    let text = rows.join("\n");

    assert!(text.contains("approval needed"), "{text}");
    // The command wraps over rows; none of it is cut or replaced by an ellipsis.
    let flat: String = rows
        .iter()
        .filter(|row| row.starts_with('▌'))
        .map(|row| row.trim_start_matches('▌').trim())
        .collect::<Vec<_>>()
        .join(" ");
    for word in command.split_whitespace() {
        assert!(flat.contains(word), "{word:?} is missing from {flat:?}");
    }
    assert!(!flat.contains('…'), "{flat:?}");
    assert!(text.contains("allow") && text.contains("deny"), "{text}");
}

#[test]
fn an_approval_that_cannot_fit_pauses_the_screen_instead_of_hiding_the_command() {
    let mut app = app();
    refused_call(&mut app, &"x".repeat(2000), "r1");
    let (rows, _) = screen(&mut app, 60, 8);
    assert!(rows.join("\n").contains("Enlarge"), "{rows:#?}");
    assert!(app.input_blocked);
}

fn multi_question() -> AskQuestion {
    AskQuestion {
        id: Some("q".to_string()),
        question: "Which ones?".to_string(),
        header: None,
        options: ["one", "two"]
            .iter()
            .map(|label| AskOption {
                label: (*label).to_string(),
                description: None,
            })
            .collect(),
        recommended: None,
        multi: true,
    }
}

#[test]
fn a_chosen_option_of_a_question_carries_the_rail_and_a_checked_box() {
    let mut app = app();
    app.apply_event(&ApiEvent::AskRequested {
        session_id: "s1".to_string(),
        ask_id: "a1".to_string(),
        questions: vec![multi_question()],
    });
    let key = crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('2'),
        crossterm::event::KeyModifiers::NONE,
    );
    app.on_key(key);
    let (rows, _) = screen(&mut app, 60, 20);
    let text = rows.join("\n");
    assert!(text.contains("? question"), "{text}");
    assert!(text.contains("▌ ▌ ☑ 2. two"), "{text}");
    assert!(text.contains("▌   ☐ 1. one"), "{text}");
}

#[test]
fn a_draft_that_matches_no_command_shows_the_empty_row() {
    let mut app = app();
    app.input.insert_text("/zzzzqq");
    let (rows, _) = screen(&mut app, 80, 24);
    let empty = rows
        .iter()
        .position(|row| row.contains("no matching commands"))
        .expect("empty row");
    // The row sits directly above the dock's top border.
    assert!(rows[empty + 1].starts_with("╭─"), "{:?}", rows[empty + 1]);
}

#[test]
fn the_ascii_dock_is_drawn_with_ascii_only() {
    let mut app = app();
    app.symbols = SymbolPreset::Ascii.symbols();
    app.input.insert_text("hello");
    let (rows, _) = screen(&mut app, 80, 24);
    let dock = &rows[rows.len() - 3..];
    assert!(dock[0].starts_with("+- idle | gpt-test | "), "{:?}", dock[0]);
    assert!(dock[1].starts_with("| > hello"), "{:?}", dock[1]);
    assert!(dock[2].starts_with('+') && dock[2].ends_with('+'), "{:?}", dock[2]);
    for row in dock {
        assert!(row.is_ascii(), "{row:?}");
    }
}

#[test]
fn a_multi_line_banner_shows_its_first_line_and_how_many_follow() {
    let mut app = app();
    app.banner = Some("cannot reach the harness\nconnection refused\nsocket gone".to_string());
    let (rows, _) = screen(&mut app, 80, 24);
    assert!(rows[0].contains("cannot reach the harness +2 lines"), "{:?}", rows[0]);
    assert!(!rows[0].contains("connection refused"), "{:?}", rows[0]);
}

#[test]
fn attachment_cards_follow_the_glyph_preset() {
    let mut app = app();
    app.symbols = SymbolPreset::Ascii.symbols();
    app.attach_text("pasted\n".repeat(20));
    let (rows, _) = screen(&mut app, 80, 24);
    assert!(rows.iter().any(|row| row.starts_with("+-")), "{rows:#?}");
    assert!(
        rows.iter().all(|row| !row.contains('╭') && !row.contains('│')),
        "{rows:#?}"
    );
}

#[test]
fn tiny_terminal_wraps_korean_too_small_notice_across_available_rows() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    let mut terminal = Terminal::new(TestBackend::new(14, 7)).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..7)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0u16;
            while x < 14 {
                let sym = buffer[(x, y)].symbol();
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1);
                line.push_str(sym);
                x = x.saturating_add(u16::try_from(w).unwrap_or(1));
            }
            line
        })
        .collect();
    let joined = rows.join("\n");
    assert!(
        joined.contains("터미널 크기가") && joined.contains("너무 작습니다"),
        "tiny terminal notice must wrap instead of chopping mid-sentence:\n{joined}"
    );
}

#[test]
fn narrow_approval_paused_notice_wraps_korean_without_clipping() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".to_string(),
        request_id: "req-1".to_string(),
        action: "bash".to_string(),
        tool_call_id: None,
        summary: None,
        message_pending: false,
        expires_at: None,
    });
    let mut terminal = Terminal::new(TestBackend::new(22, 6)).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..6)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0u16;
            while x < 22 {
                let sym = buffer[(x, y)].symbol();
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1);
                line.push_str(sym);
                x = x.saturating_add(u16::try_from(w).unwrap_or(1));
            }
            line
        })
        .collect();
    let compact = rows.join("\n").replace(['\n', ' '], "");
    assert!(
        compact.contains("승인이일시중지되었습니다.") && compact.contains("터미널창을넓혀주세요."),
        "approval paused notice clipped at 22x6:\n{}",
        rows.join("\n")
    );
}

#[test]
fn narrow_short_ask_prompt_keeps_all_options_and_hint_visible() {
    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    app.apply_event(&ApiEvent::AskRequested {
        session_id: "s1".to_string(),
        ask_id: "ask-narrow".to_string(),
        questions: vec![AskQuestion {
            id: Some("q1".to_string()),
            header: Some("배포 확인".to_string()),
            question: "환경을 선택해 주세요.\n신중하게 골라야 합니다.".to_string(),
            options: vec![
                AskOption {
                    label: "스테이징".to_string(),
                    description: Some("테스트 서버".to_string()),
                },
                AskOption {
                    label: "프로덕션".to_string(),
                    description: Some("운영 서버".to_string()),
                },
                AskOption {
                    label: "취소".to_string(),
                    description: Some("중단".to_string()),
                },
            ],
            multi: false,
            recommended: Some(0),
        }],
    });
    let mut terminal = Terminal::new(TestBackend::new(26, 10)).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..10)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0u16;
            while x < 26 {
                let sym = buffer[(x, y)].symbol();
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1);
                line.push_str(sym);
                x = x.saturating_add(u16::try_from(w).unwrap_or(1));
            }
            line
        })
        .collect();
    let compact = rows.join("\n").replace(['\n', ' ', '▌'], "");
    assert!(
        compact.contains("1.스테이징")
            && compact.contains("2.프로덕션")
            && compact.contains("3.취소")
            && compact.contains("선택지번호를누르세요"),
        "short narrow Ask prompt clipped options or hint at 26x10:\n{}",
        rows.join("\n")
    );
}

#[test]
fn waiting_prompt_keeps_ctrl_c_stop_over_completion_hint_and_short_overlay_does_not_deadlock() {
    // 1. A dismissed slash draft (`/mod`) must not override `ctrl+c stop` on the bottom border.
    let mut app = app();
    app.pending_turn = true;
    for ch in "/mod".chars() {
        app.input.insert(ch);
    }
    app.slash.dismiss();
    app.prompt = Some(crate::prompts::Prompt::approval("r1".into(), "bash".into()));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let bottom: String = (0..80).map(|x| terminal.backend().buffer()[(x, 23)].symbol()).collect();
    assert!(bottom.contains("ctrl+c stop"), "bottom border: {bottom}");
    assert!(!bottom.contains("/model"), "completion hint leaked: {bottom}");

    // 2. On a short terminal, an open overlay above an approval must remain visible
    //    and must never set `input_blocked = true`.
    let mut short_app = app;
    short_app.info = Some(crate::overlays::info::InfoOverlay::new("Report", "overlay body"));
    let mut short_term = Terminal::new(TestBackend::new(40, 8)).expect("short backend");
    crate::draw(&mut short_term, &mut short_app).expect("draw short");
    assert!(
        !short_app.input_blocked,
        "an open overlay must remain interactive on a short terminal"
    );
}
