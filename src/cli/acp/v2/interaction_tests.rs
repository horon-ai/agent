//! IS-10, IS-12, IS-14 and IS-15 over a scripted daemon: v2 permission
//! requests, config options, form elicitation and the auth methods.

use super::super::tests::connection_core::*;
use super::super::*;
use super::state::V2Session;
use super::tests::assert_matches;

const SID: &str = "s1";
const CWD: &str = "/work";

/// A v2 client that sent `capabilities` (the v2 field name) in `initialize`,
/// and the `initialize` result it was answered.
async fn v2_client_with(capabilities: Value) -> (Client, Value) {
    let mut client = start_client_with(None);
    client
        .send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":2,
            "info":{"name":"t9-client","version":"1.0.0"},
            "capabilities":capabilities}}))
        .await;
    let response = client.recv().await;
    assert_eq!(response["result"]["protocolVersion"], 2, "{response}");
    (client, response["result"].clone())
}

async fn v2_client() -> Client {
    v2_client_with(json!({})).await.0
}

/// A v2 session on a scripted daemon with cwd `/work`, wired as `session/new`
/// wires one.
async fn attach_v2(client: &Client) -> (Arc<DaemonSession>, FakeDaemon) {
    let (session, daemon) = daemon_pair(SID);
    *session.cwd.lock().await = Some(PathBuf::from(CWD));
    let events = session.open_v2_stream();
    assert!(
        session
            .v2
            .set(Arc::new(V2Session::new(events, PROMPT_CANCEL_BOUND)))
            .is_ok()
    );
    client.runtime.install_session_bridge(&session);
    offer_models(&session, 2).await;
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

fn permission_requested(request_id: &str, tool_name: &str, input: Value) -> Value {
    json!({"type":"tool_permission_requested","request_id":request_id,"tool_call_id":format!("call-{request_id}"),
        "tool_name":tool_name,"title":format!("{tool_name}: approval required"),"input":input})
}

fn answered(call: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":call,"result":result})
}

fn selected(option_id: &str) -> Value {
    json!({"outcome":{"outcome":"selected","optionId":option_id}})
}

fn request(id: Value, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

/// The next frame must be a v2 `session/request_permission`; returns it.
async fn expect_permission_request(client: &mut Client) -> Value {
    let request = client.recv().await;
    assert_eq!(request["method"], "session/request_permission", "{request}");
    assert_matches("RequestPermissionRequest", &request["params"]);
    request
}

async fn expect_decision(daemon: &mut FakeDaemon, request_id: &str, decision: &str) {
    let answer = daemon.recv_type("permission_decision").await;
    assert_eq!(answer["request_id"], request_id, "{answer}");
    assert_eq!(answer["decision"], decision, "{answer}");
    daemon.emit(json!({"type":"ack","id":answer["id"]})).await;
}

#[tokio::test]
async fn permission_v2_has_title_and_subject() {
    let mut client = v2_client().await;
    let (_session, mut daemon) = attach_v2(&client).await;
    daemon
        .emit(permission_requested(
            "p1",
            "write",
            json!({"file_path":"a.txt","content":"x"}),
        ))
        .await;
    let request = expect_permission_request(&mut client).await;
    let params = &request["params"];
    assert_eq!(params["sessionId"], SID);
    assert_eq!(params["title"], "Allow writing file?", "{params}");
    assert_eq!(params["description"], "HoronAgent wants to run write.", "{params}");
    assert!(params.get("toolCall").is_none(), "no v1 toolCall root: {params}");
    assert_eq!(
        params["subject"],
        json!({"type":"tool_call","toolCall":{
            "toolCallId":"call-p1","name":"write","title":"Writing file","kind":"edit","status":"pending",
            "rawInput":{"file_path":"a.txt","content":"x"}}}),
        "{params}"
    );
    let option_ids: Vec<&str> = params["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["optionId"].as_str().unwrap())
        .collect();
    // This request names one path, so a v2 client also gets the two scoped
    // answers; v1 stays at the four below (golden-v1-frames.jsonl).
    assert_eq!(
        option_ids,
        [
            OPTION_ALLOW_ONCE,
            OPTION_ALLOW_ALWAYS,
            OPTION_ALLOW_PATH,
            OPTION_ALLOW_FOLDER,
            OPTION_REJECT_ONCE,
            OPTION_REJECT_ALWAYS
        ]
    );
    client
        .send(answered(&request["id"], selected(OPTION_ALLOW_ALWAYS)))
        .await;
    expect_decision(&mut daemon, "p1", "allow").await;

    // The remembered answer is shared with v1: no second request.
    daemon
        .emit(permission_requested("p2", "write", json!({"file_path":"b.txt"})))
        .await;
    expect_decision(&mut daemon, "p2", "allow").await;
    assert!(client.barrier("remembered").await.is_empty());
    client.close_stdin().await;
}

#[tokio::test]
async fn auth_login_and_logout_flow() {
    let mut client = v2_client().await;
    let (_session, mut daemon) = attach_v2(&client).await;
    client.runtime.ready.store(true, Ordering::SeqCst);

    client.send(request(json!(1), "auth/logout", json!({}))).await;
    let (_, response) = client.recv_response(json!(1)).await;
    assert_eq!(response["result"], json!({}), "{response}");
    assert_matches("LogoutAuthResponse", &response["result"]);

    let gated = [
        request(json!(2), "session/new", json!({"cwd":CWD})),
        request(json!(3), "session/resume", json!({"sessionId":SID,"cwd":CWD})),
        prompt(json!(4), SID),
    ];
    for message in gated {
        let id = message["id"].clone();
        client.send(message).await;
        let (_, response) = client.recv_response(id).await;
        assert_eq!(response["error"]["code"], ACP_AUTH_REQUIRED, "{response}");
    }

    // The removed terminal method and malformed logins leave the connection
    // logged out.
    for (id, params) in [
        (5, json!({"methodId": "horon-agent-terminal-login"})),
        (6, json!({"methodId": "nope"})),
        (7, json!({})),
    ] {
        client.send(request(json!(id), "auth/login", params.clone())).await;
        let (_, response) = client.recv_response(json!(id)).await;
        assert_eq!(
            response["error"]["code"], JSONRPC_INVALID_PARAMS,
            "{params}: {response}"
        );
    }
    client.send(prompt(json!(8), SID)).await;
    let (_, response) = client.recv_response(json!(8)).await;
    assert_eq!(response["error"]["code"], ACP_AUTH_REQUIRED, "{response}");

    client
        .send(request(
            json!(9),
            "auth/login",
            json!({"methodId": AUTH_METHOD_CREDENTIALS}),
        ))
        .await;
    let (_, response) = client.recv_response(json!(9)).await;
    assert_eq!(response["result"], json!({}), "{response}");
    assert_matches("LoginAuthResponse", &response["result"]);

    // Logged in again: the prompt reaches the daemon and is acknowledged.
    client.send(prompt(json!(10), SID)).await;
    let message = daemon.recv_type("message").await;
    daemon
        .emit(json!({"type":"user_message_inserted","id":message["id"],"message_id":"m1"}))
        .await;
    let (_, response) = client.recv_response(json!(10)).await;
    assert_eq!(response["result"], json!({"messageId":"m1"}), "{response}");
    client.close_stdin().await;
}
