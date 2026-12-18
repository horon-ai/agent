//! IS-4 and IS-5 over a scripted daemon: v2 prompt acknowledgment, pre-insertion
//! refusals, withdrawal, foreground state updates and `session/close`.

use super::super::tests::connection_core::*;
use super::super::*;
use super::state::V2Session;

const SID: &str = "s1";

async fn v2_client() -> Client {
    let mut client = start_client_with(None);
    client.initialize_v2().await;
    client
}

/// A v2 session on a scripted daemon, wired as `session/new` wires one: v2
/// state, side channel, a usable model, then its stream task.
async fn attach_v2(client: &Client, close_bound: Duration) -> (Arc<DaemonSession>, FakeDaemon) {
    let (session, daemon) = daemon_pair(SID);
    let events = session.open_v2_stream();
    assert!(session.v2.set(Arc::new(V2Session::new(events, close_bound))).is_ok());
    client.runtime.install_session_bridge(&session);
    offer_models(&session, 1).await;
    let session = Arc::new(session);
    client
        .runtime
        .sessions
        .lock()
        .await
        .insert(SID.to_string(), Arc::clone(&session));
    client.runtime.start_v2_stream(&session);
    (session, daemon)
}

fn inserted(id: u64, message_id: &str) -> Value {
    json!({"type":"user_message_inserted","id":id,"message_id":message_id})
}

fn running(run_id: &str, start: &str, user_content: Option<&str>) -> Value {
    let mut event = json!({"type":"foreground_state","session_id":SID,"running":true,"run_id":run_id,
        "start_message_id":start});
    if let Some(text) = user_content {
        event["user_content"] = json!(text);
    }
    event
}

fn idle(run_id: &str, start: &str, stop_reason: &str) -> Value {
    json!({"type":"foreground_state","session_id":SID,"running":false,"run_id":run_id,
        "start_message_id":start,"stop_reason":stop_reason})
}

fn text(delta: &str) -> Value {
    json!({"type":"text_delta","text":delta})
}

/// The id of the next `message` request the adapter writes.
async fn next_message(daemon: &mut FakeDaemon) -> u64 {
    let message = daemon.recv_type("message").await;
    let id = message["id"].as_u64().expect("a message id");
    assert!(
        id >= V2_MESSAGE_ID_BASE,
        "v2 message ids come from the high range: {message}"
    );
    id
}

/// Every line the adapter wrote for daemon events sent before this point: the
/// session's stream task writes the marker's `session_info_update` after them.
async fn daemon_barrier(client: &mut Client, daemon: &mut FakeDaemon, tag: &str) -> Vec<Value> {
    daemon
        .emit(json!({"type":"session_renamed","session_id":SID,"display_title":tag}))
        .await;
    let mut before = Vec::new();
    loop {
        let line = client.recv().await;
        if line["params"]["update"]["sessionUpdate"] == "session_info_update"
            && line["params"]["update"]["title"] == tag
        {
            return before;
        }
        before.push(line);
    }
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

#[tokio::test]
async fn prompt_answers_message_id_on_insert_not_on_done() {
    let mut client = v2_client().await;
    let (_session, mut daemon) = attach_v2(&client, PROMPT_CANCEL_BOUND).await;
    client.send(prompt(json!(1), SID)).await;
    let id = next_message(&mut daemon).await;
    assert!(
        daemon_barrier(&mut client, &mut daemon, "queued").await.is_empty(),
        "nothing is answered before insertion"
    );

    daemon.emit(inserted(id, "m1")).await;
    let (before, response) = client.recv_response(json!(1)).await;
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(response["result"], json!({"messageId":"m1"}), "{response}");

    daemon.emit(running("r1", "m1", Some("hi"))).await;
    daemon.emit(text("hello")).await;
    daemon.emit(json!({"type":"done","id":id})).await;
    daemon.emit(idle("r1", "m1", "end_turn")).await;
    let lines = daemon_barrier(&mut client, &mut daemon, "turn").await;
    assert_eq!(
        kinds(&lines),
        [
            "user_message",
            "state_update:running",
            "agent_message_chunk",
            "state_update:idle"
        ],
        "{lines:?}"
    );
    let updates = updates(&lines);
    assert_eq!(updates[0]["messageId"], "m1");
    assert_eq!(updates[0]["content"], json!([{"type":"text","text":"hi"}]));
    assert_eq!(updates[3]["stopReason"], "end_turn");
    assert!(
        lines.iter().all(|line| line.get("id").is_none()),
        "the turn's Done answers nothing: {lines:?}"
    );
    client.close_stdin().await;
}

#[tokio::test]
async fn cancel_request_before_insert_withdraws_32800_after_insert_ignored() {
    let mut client = v2_client().await;
    let (_session, mut daemon) = attach_v2(&client, PROMPT_CANCEL_BOUND).await;

    client.send(prompt(json!("a"), SID)).await;
    let first = next_message(&mut daemon).await;
    client
        .send(json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":"a"}}))
        .await;
    let withdraw = daemon.recv().await;
    assert_eq!(
        withdraw["type"], "withdraw_message",
        "never a daemon cancel: {withdraw}"
    );
    assert_eq!(withdraw["message_request_id"], first, "{withdraw}");
    daemon.emit(json!({"type":"done","id":withdraw["id"]})).await;
    let (before, response) = client.recv_response(json!("a")).await;
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(response["error"]["code"], JSONRPC_REQUEST_CANCELLED, "{response}");

    client.send(prompt(json!("b"), SID)).await;
    let second = next_message(&mut daemon).await;
    daemon.emit(inserted(second, "m2")).await;
    let (_, response) = client.recv_response(json!("b")).await;
    assert_eq!(response["result"], json!({"messageId":"m2"}), "{response}");
    daemon.emit(running("r2", "m2", None)).await;
    daemon_barrier(&mut client, &mut daemon, "running").await;
    client
        .send(json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":"b"}}))
        .await;
    client
        .send(json!({"jsonrpc":"2.0","id":"cancel","method":"session/cancel","params":{"sessionId":SID}}))
        .await;
    let (before, response) = client.recv_response(json!("cancel")).await;
    assert!(
        before.iter().all(|line| line.get("id").is_none()),
        "the inserted prompt is not answered again: {before:?}"
    );
    assert_eq!(response["result"], json!({}), "{response}");
    let next = daemon.recv().await;
    assert_eq!(
        (&next["type"], &next["run_id"]),
        (&json!("cancel_turn"), &json!("r2")),
        "$/cancel_request of an inserted prompt reaches no daemon; the session cancel names the run: {next}"
    );
    client.close_stdin().await;
}
