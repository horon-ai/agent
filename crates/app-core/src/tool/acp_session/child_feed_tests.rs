use super::*;
use crate::tool::acp_session::{claim_turn, clear, install_with_version};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn events(rx: &mut UnboundedReceiver<ServerEvent>) -> Vec<(String, Value)> {
    let mut seen = Vec::new();
    while let Ok(event) = rx.try_recv() {
        let ServerEvent::Notification {
            notification_type:
                NotificationType::Message {
                    scope: Some(scope),
                    tldr: Some(job),
                },
            message,
            ..
        } = event
        else {
            panic!("unexpected event: {event:?}");
        };
        let body = if scope == EVENT_SCOPE {
            serde_json::from_str(&message).expect("event JSON")
        } else {
            Value::String(message)
        };
        seen.push((job, body));
    }
    seen
}

fn call(feed: &mut ChildFeed, input: &str, output: &str) {
    feed.observe(&ServerEvent::ToolStart {
        id: "c1".into(),
        name: "bash".into(),
    });
    feed.observe(&ServerEvent::ToolInput {
        id: None,
        delta: input.into(),
    });
    feed.observe(&ServerEvent::ToolExec {
        id: "c1".into(),
        name: "bash".into(),
    });
    feed.observe(&ServerEvent::ToolDone {
        id: "c1".into(),
        name: "bash".into(),
        output: output.into(),
        error: None,
        verdict: None,
    });
}

const SECRET: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

#[test]
fn a_child_sends_redacted_and_bounded_tool_calls_to_an_editor_that_asked() {
    let (tx, mut rx) = unbounded_channel();
    let token = install_with_version("feed-tools", "conn", tx, None, Detail::Tools);
    let mut feed = ChildFeed::for_task(watcher("feed-tools").expect("watcher"), "job", "Reader", false);

    feed.started("inspect sample.rs", true);
    let input = json!({"command": format!("deploy {SECRET}"), "note": "x".repeat(INPUT_CHARS * 2)});
    call(&mut feed, &input.to_string(), &format!("token {SECRET}"));
    feed.observe(&ServerEvent::TextDelta { text: "All ".into() });
    feed.observe(&ServerEvent::TextDelta { text: "good".into() });
    feed.flush();
    feed.ended("completed", "All good");

    let seen = events(&mut rx);
    let kinds: Vec<_> = seen
        .iter()
        .map(|(_, event)| event["kind"].as_str().unwrap_or("text"))
        .collect();
    assert_eq!(kinds, ["started", "tool", "tool_done", "text", "ended"]);
    assert!(seen.iter().all(|(job, _)| job == "job"));
    let sent = serde_json::to_string(&seen).expect("json");
    assert!(!sent.contains(SECRET), "{sent}");
    let command = seen[1].1["input"]["command"].as_str().expect("command");
    assert!(command.starts_with("deploy "), "{command}");
    assert!(seen[1].1["input"].to_string().chars().count() < INPUT_CHARS + 100);
    assert_eq!(seen[3].1, "All good");
    assert_eq!(seen[4].1["state"], "completed");
    clear("feed-tools", token);
}

#[test]
fn an_editor_that_asked_for_text_only_gets_no_tool_call() {
    let (tx, mut rx) = unbounded_channel();
    let token = install_with_version("feed-text", "conn", tx, None, Detail::Text);
    let mut feed = ChildFeed::for_task(watcher("feed-text").expect("watcher"), "job", "Reader", false);
    feed.started("inspect", false);
    call(&mut feed, "{}", "out");
    feed.observe(&ServerEvent::TextDelta { text: "line\n".into() });
    feed.ended("completed", "line");
    assert_eq!(events(&mut rx), [("job".to_owned(), Value::from("line\n"))]);
    assert!(ChildFeed::for_worker("feed-text-worker", "feed-text", "otter").is_none());
    clear("feed-text", token);
}

#[test]
fn what_a_worker_starts_reaches_the_same_editor_and_no_other_client() {
    let (tx, mut rx) = unbounded_channel();
    let token = install_with_version("feed-root", "conn", tx, None, Detail::Tools);
    let worker = ChildFeed::for_worker("feed-worker", "feed-root", "otter").expect("worker feed");
    let nested = ChildFeed::for_task(watcher("feed-worker").expect("nested"), "nested-job", "Inner", false);
    nested.ended("failed", "boom");
    assert_eq!(events(&mut rx)[0].0, "nested-job");

    drop(worker);
    assert_eq!(watcher("feed-worker"), None);

    // A turn another client started belongs to that client.
    let turn = claim_turn("feed-root", None);
    assert_eq!(watcher("feed-root"), None);
    drop(turn);
    clear("feed-root", token);
    assert_eq!(watcher("feed-root"), None);
    nested.ended("failed", "too late");
    assert!(events(&mut rx).is_empty());

    // A memory-only session never streams child events, even to a watching editor.
    let (mem_tx, _mem_rx) = unbounded_channel();
    let mem_token = install_with_version("feed-mem", "conn", mem_tx, None, Detail::Tools);
    let _mem_policy = crate::tool::register_session_tool_policy("feed-mem", None, std::collections::HashSet::new());
    crate::tool::register_session_memory_only("feed-mem", true);
    assert_eq!(watcher("feed-mem"), None);
    assert!(ChildFeed::for_worker("feed-mem-worker", "feed-mem", "otter").is_none());
    clear("feed-mem", mem_token);
}
