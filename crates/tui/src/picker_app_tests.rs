//! The picker in the client: `/model` and `/resume` from the slash line to the
//! state a chosen row leaves behind.
//!
//! These drive a real [`App`] the way the interface does, so a pass means the
//! command opened the list, the key that should be the list's stayed the
//! list's, and a session switch really cleared what belonged to the session
//! that was open.

use crate::app::App;
use crate::prompts::Prompt;
use crate::sdk_bridge::AttachedSession;
use crate::transcript::Item;
use horon_agent_sdk::HistoryMessage;

fn app() -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    App::new("socket · session_a".to_string(), receiver)
}

/// A message waiting to be sent, in the shape the queue holds.
fn queued(text: String) -> crate::app::Message {
    crate::app::Message {
        text: text.clone(),
        display: text,
    }
}

fn history(rows: &[(&str, &str)]) -> Vec<HistoryMessage> {
    rows.iter()
        .map(|(role, content)| HistoryMessage {
            role: (*role).to_string(),
            content: (*content).to_string(),
            response_stats: None,
            answer: None,
            message_id: None,
            tool: None,
        })
        .collect()
}

#[test]
fn attaching_clears_the_old_session_and_replays_the_stored_one() {
    let mut app = app();
    // State that belongs to the session about to be left behind.
    app.pending_turn = true;
    app.session_status = Some("generating".to_string());
    app.queue.push(queued("queued".to_string()));
    app.prompt = Some(Prompt::approval("req-1".to_string(), "bash".to_string()));
    app.resend_held = true;
    app.scroll.up(12);
    app.model = Some("old-model".to_string());
    app.provider = Some("old-provider".to_string());
    app.tokens = Some(crate::statusline::TokenTotals {
        input: 1,
        output: 2,
        cache_read: 0,
        cache_creation: 0,
    });
    app.transcript.push_user("the old session said this");

    app.attach_session(
        AttachedSession {
            description: "socket · session_b".to_string(),
            session_id: "session_b".to_string(),
            status: "idle".to_string(),
            model: Some("new-model".to_string()),
            effort: Some("high".to_string()),
            history: history(&[
                ("user", "hello from before"),
                ("assistant", "and the answer"),
                ("tool", "a tool row"),
            ]),
            title: None,
        },
        false,
    );

    assert!(!app.pending_turn, "the turn of the old session survived the switch");
    assert_eq!(app.session_status.as_deref(), Some("idle"));
    assert!(app.queue.is_empty(), "the queue of the old session survived the switch");
    assert!(app.prompt.is_none(), "a prompt of the old session survived the switch");
    assert!(app.waiting_prompts.is_empty());
    assert!(!app.resend_held);
    assert!(
        app.scroll.is_following(),
        "the view stayed held above the new conversation"
    );
    assert_eq!(app.session_id.as_deref(), Some("session_b"));
    assert_eq!(app.description, "socket · session_b");
    assert_eq!(app.model.as_deref(), Some("new-model"));
    assert_eq!(
        app.reasoning_effort.as_deref(),
        Some("high"),
        "the effort the attached session reported is not on the status line"
    );
    assert!(app.provider.is_none(), "the provider of the old session survived");
    assert!(app.tokens.is_none(), "the token counts of the old session survived");

    let items: Vec<String> = app
        .transcript
        .items()
        .iter()
        .map(|item| match item {
            Item::User(text) => format!("user:{text}"),
            Item::Assistant(text) => format!("assistant:{text}"),
            Item::Notice(text) => format!("notice:{text}"),
            other => format!("other:{other:?}"),
        })
        .collect();
    assert_eq!(
        items,
        vec![
            "user:hello from before".to_string(),
            "assistant:and the answer".to_string(),
            "notice:resumed session_b".to_string(),
        ],
        "the stored conversation was not replayed as it was stored"
    );
}

#[test]
fn attaching_swarm_worker_strips_trailing_and_leading_system_reminders() {
    let mut app = app();
    app.attach_session(
        AttachedSession {
            description: "socket · worker_1".to_string(),
            session_id: "worker_1".to_string(),
            status: "idle".to_string(),
            model: Some("mock".to_string()),
            effort: None,
            history: history(&[
                ("user", "<system-reminder>\n# Session Context\n</system-reminder>"),
                (
                    "user",
                    "하위 분석 작업: 한국어 로그 점검\n\n<system-reminder>\nSWARM COMPLETION REPORT REQUIRED\nBefore finishing, call the swarm tool.\n</system-reminder>",
                ),
                (
                    "user",
                    "예시:\n<system-reminder>quoted</system-reminder>\n닫는 태그 끝 </system-reminder>",
                ),
                ("assistant", "한국어 하위 작업자 완료 보고입니다."),
            ]),
            title: None,
        },
        false,
    );

    let users: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::User(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        users,
        vec![
            "하위 분석 작업: 한국어 로그 점검",
            "예시:\n<system-reminder>quoted</system-reminder>\n닫는 태그 끝 </system-reminder>",
        ]
    );
}

/// The list opens before every conversation is read. What is read later must
/// not move the cursor or the pins, and stops when nobody looks at it.
#[test]
fn a_session_read_after_the_list_opened_fills_its_row_in_place() {
    let row = |id: &str, said: &[&str]| crate::sdk_bridge::SessionRow {
        id: id.to_string(),
        label: format!("title {id}"),
        detail: "12-28 10:00".to_string(),
        current: false,
        preview: std::iter::once("/w · 12-28 10:00")
            .chain(said.iter().copied())
            .map(str::to_string)
            .collect(),
    };
    let mut app = app();
    assert!(!app.sessions_read(vec![row("a", &[])], false), "no list is open");

    app.submit("/resume");
    app.show_sessions(vec![row("a", &[]), row("b", &[]), row("c", &[])]);
    app.toggle_session_pin("c");
    let selected = |app: &App| app.picker.as_ref().unwrap().selected_row().unwrap().value.clone();
    app.picker_key(crossterm::event::KeyCode::Down.into());
    let under_cursor = selected(&app);
    assert!(app.sessions_read(vec![row("b", &["you: the zebra crossing"])], false));
    assert_eq!(selected(&app), under_cursor);
    app.picker_key(crossterm::event::KeyCode::Up.into());
    assert!(app.sessions_read(vec![row("c", &["you: hello"])], false));
    assert!(app.picker.as_ref().unwrap().selected_row().unwrap().pinned);
    for ch in "zebra".chars() {
        app.picker_key(crossterm::event::KeyCode::Char(ch).into());
    }
    assert_eq!(selected(&app), "b");
    assert!(!app.sessions_read(vec![row("b", &[])], true), "another list is open");
}
