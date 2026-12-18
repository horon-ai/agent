//! IS-5, IS-6, IS-12 and IS-13 over a scripted daemon: v2 `session/new`,
//! `session/resume` with and without replay, the current-state snapshot, and
//! the `session/list` rows.

use super::super::tests::connection_core::*;
use super::super::*;
use super::tests::{assert_matches, assert_update_matches};
use crate::session::reasoning_line_markup;
use tokio::sync::mpsc;

const SID: &str = "session_t10_resume";
const CWD: &str = "/work";
const TITLE: &str = "Fix the parser";
const UPDATED_AT: &str = "2026-10-28T12:00:00.000Z";

fn catalog() -> SessionCatalog {
    Arc::new(|session_id: &str| {
        (session_id == SID).then(|| CatalogInfo {
            title: Some(TITLE.to_string()),
            updated_at: UPDATED_AT.to_string(),
        })
    })
}

/// A v2 client whose daemon connections the test scripts.
async fn v2_client() -> (Client, mpsc::UnboundedReceiver<FakeDaemon>) {
    let (connector, daemons) = scripted_daemon();
    let mut client = start_client_with_catalog(connector, catalog());
    client.initialize_v2().await;
    (client, daemons)
}

fn request(id: Value, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn resume(id: Value, replay_from: Option<Value>) -> Value {
    let mut params = json!({"sessionId":SID,"cwd":CWD,"mcpServers":[]});
    if let Some(cursor) = replay_from {
        params["replayFrom"] = cursor;
    }
    request(id, "session/resume", params)
}

fn history(id: &Value, messages: Value) -> Value {
    json!({"type":"history","id":id,"session_id":SID,"provider_model":"m0",
        "available_models":["m0","m1"],"messages":messages,"acp_protocol_version":2})
}

fn snapshot(running: bool, awaiting_user: bool, start: Option<&str>) -> Value {
    json!({"type":"foreground_state","session_id":SID,"running":running,
        "run_id":if running { "r1" } else { "" },"start_message_id":start,
        "awaiting_user":awaiting_user,"snapshot":true})
}

fn idle_snapshot() -> Value {
    snapshot(false, false, None)
}

/// A reasoning block as the daemon renders it into an assistant row.
fn thought(text: &str) -> String {
    format!("{}\n", reasoning_line_markup(text))
}

/// The daemon end of one v2 attach: the target's History and `Done`, then
/// `after_done` (the foreground snapshot and whatever the daemon queued around
/// it), then the approval-mode resync the attach sends.
async fn serve_attach(
    daemons: &mut mpsc::UnboundedReceiver<FakeDaemon>,
    messages: Value,
    after_done: Vec<Value>,
) -> FakeDaemon {
    let mut daemon = within("the attach connection", daemons.recv())
        .await
        .expect("the attach connection");
    let subscribe = daemon.recv_type("subscribe").await;
    assert_eq!(subscribe["target_session_id"], SID, "{subscribe}");
    daemon.emit(json!({"type":"ack","id":subscribe["id"]})).await;
    daemon.emit(history(&subscribe["id"], messages)).await;
    daemon.emit(json!({"type":"done","id":subscribe["id"]})).await;
    for event in after_done {
        daemon.emit(event).await;
    }
    let mode = daemon.recv_type("set_session_approval_mode").await;
    daemon.emit(json!({"type":"ack","id":mode["id"]})).await;
    daemon
}

/// `sessionUpdate`, with the state of a `state_update`, of every update line.
fn kinds(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["method"] == "session/update")
        .map(|line| {
            let update = &line["params"]["update"];
            let kind = update["sessionUpdate"].as_str().unwrap_or_default().to_string();
            match update["state"].as_str() {
                Some(state) => format!("{kind}:{state}"),
                None => kind,
            }
        })
        .collect()
}

fn updates(lines: &[Value]) -> Vec<&Value> {
    lines
        .iter()
        .filter(|line| line["method"] == "session/update")
        .map(|line| &line["params"]["update"])
        .collect()
}

/// Every update is a valid v2 update, and none is a v1 `tool_call` or a
/// `current_mode_update`.
fn assert_v2_updates(lines: &[Value]) {
    for update in updates(lines) {
        assert_update_matches(update);
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        assert!(
            kind != "tool_call" && kind != "current_mode_update",
            "a v1-only update on v2: {update}"
        );
    }
}

/// One finished turn of `m1` as the History stores it: the prompt, a round
/// with reasoning, text and a read call, the call's result, and the answer.
fn finished_turn() -> Value {
    json!([
        {"role":"user","content":"read a.rs","message_id":"m1","turn_start":true},
        {"role":"assistant","content":format!("{}I will read it.", thought("checking the file")),
            "tool_calls":["read"],"message_id":"m1-a"},
        {"role":"tool","content":"fn main() {}","message_id":"m1-r",
            "tool_data":{"id":"call_1","name":"read","input":{"file_path":"a.rs"}}},
        {"role":"assistant","content":"done","message_id":"m1-b"}
    ])
}

#[tokio::test]
async fn resume_from_start_replays_upserts_then_snapshot_then_response() {
    let (mut client, mut daemons) = v2_client().await;
    client.send(resume(json!(1), Some(json!({"type":"start"})))).await;
    let _daemon = serve_attach(&mut daemons, finished_turn(), vec![idle_snapshot()]).await;
    let (before, response) = client.recv_response(json!(1)).await;
    assert_eq!(
        kinds(&before),
        [
            "user_message",
            "agent_thought",
            "agent_message",
            "tool_call_update",
            "agent_message",
            "replay_complete",
            "session_info_update",
            "state_update:idle"
        ],
        "{before:?}"
    );
    assert_v2_updates(&before);
    let updates = updates(&before);
    assert_eq!(
        updates[0],
        &json!({"sessionUpdate":"user_message","messageId":"m1",
            "content":[{"type":"text","text":"read a.rs"}]})
    );
    assert_eq!(updates[1]["messageId"], "m1:t1");
    assert_eq!(
        updates[1]["content"],
        json!([{"type":"text","text":"checking the file"}])
    );
    assert_eq!(updates[2]["messageId"], "m1:a1");
    assert_eq!(updates[2]["content"], json!([{"type":"text","text":"I will read it."}]));
    assert_eq!(
        updates[3],
        &json!({"sessionUpdate":"tool_call_update","toolCallId":"call_1","name":"read",
            "title":tool_title("read"),"kind":tool_kind("read"),"status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"fn main() {}"}}],
            "locations":[{"path":"/work/a.rs"}],"rawInput":{"file_path":"a.rs"}})
    );
    assert_eq!(updates[4]["messageId"], "m1:a2");
    assert_eq!(updates[5], &json!({"sessionUpdate":"replay_complete"}));
    assert!(
        updates[7].get("stopReason").is_none(),
        "an idle snapshot reports no completion: {}",
        updates[7]
    );
    assert_matches("ResumeSessionResponse", &response["result"]);
    client.close_stdin().await;
}
