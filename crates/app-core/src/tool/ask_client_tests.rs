#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{AskTool, Tool, ToolContext};
use crate::config::AskPolicy;
use crate::tool::ToolExecutionMode;
use crate::tool::ask_bridge::{self, AskPrompt};
use horon_agent_tool_types::AskAnswer;
use serde_json::{Value, json};
/// The ask bridge is process-global: `ask_bridge::clear_all` empties the whole
/// registry, including the install a sibling test made a moment earlier, so two
/// of these tests running side by side leave one of them waiting on a channel
/// nobody holds, which panics on "the tool asks". Each test takes the crate's
/// shared test lock instead, the same lock the receipt-ledger tests that share
/// these globals already hold, so the bridge is only ever touched by one test
/// at a time.
fn bridge_guard() -> std::sync::MutexGuard<'static, ()> {
    crate::storage::lock_test_env()
}

fn context(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn two_questions() -> Value {
    json!({
        "questions": [
            {
                "id": "scope",
                "question": "Which surface should change?",
                "options": [
                    {"label": "daemon only"},
                    {"label": "daemon and desktop"},
                    {"label": "every client"}
                ],
                "recommended": 1
            },
            {
                "id": "style",
                "question": "How strict should validation be?",
                "options": [
                    {"label": "lenient"},
                    {"label": "strict"}
                ]
            }
        ]
    })
}

fn answer(question_id: &str, labels: &[&str]) -> AskAnswer {
    AskAnswer {
        question_id: question_id.to_string(),
        question: String::new(),
        selected: labels.iter().map(|label| label.to_string()).collect(),
        auto_resolved: false,
    }
}

#[tokio::test]
async fn an_attached_ask_client_answers_and_its_label_reaches_the_result() {
    let _bridge = bridge_guard();
    let session = "ask-client-answers";
    ask_bridge::clear_all();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install(session, tx);

    let client = tokio::spawn(async move {
        let prompt = rx.recv().await.expect("the tool asks");
        assert_eq!(prompt.questions.len(), 2);
        assert_eq!(prompt.questions[0].id.as_deref(), Some("scope"));
        prompt
            .response_tx
            .send(vec![answer("scope", &["every client"]), answer("style", &["strict"])])
            .expect("the tool is still waiting");
        prompt.ask_id
    });

    let output = AskTool::with_policy(AskPolicy::Recommended)
        .execute(two_questions(), context(session))
        .await
        .expect("the client answer resolves the tool");

    let ask_id = client.await.expect("client task");
    assert!(ask_id.starts_with("ask"), "the emitted id is the ask id: {ask_id}");

    let metadata = output.metadata.expect("answers travel in metadata");
    let answers = metadata["answers"].as_array().expect("answers array");
    assert_eq!(answers[0]["selected"], json!(["every client"]));
    assert_eq!(answers[1]["selected"], json!(["strict"]));
    assert_eq!(
        answers[0]["auto_resolved"],
        json!(false),
        "a human choice is not an automatic one"
    );
    assert!(output.output.contains("every client"), "{}", output.output);
    assert!(output.output.contains("selected by the person"), "{}", output.output);
    assert!(
        !output.output.contains("automatically"),
        "a human answer must not be described as automatic: {}",
        output.output
    );

    ask_bridge::clear(session, token);
    ask_bridge::clear_all();
}

#[tokio::test]
async fn disconnecting_second_ask_client_falls_back_to_first_client() {
    let _bridge = bridge_guard();
    let session = "ask-two-clients";
    ask_bridge::clear_all();
    let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token1 = ask_bridge::install(session, tx1);
    let (tx2, _rx2) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token2 = ask_bridge::install(session, tx2);

    // Second client leaves; first client is still attached and must receive asks.
    ask_bridge::clear(session, token2);

    let client1 = tokio::spawn(async move {
        let prompt = rx1.recv().await.expect("first client receives ask after second leaves");
        prompt
            .response_tx
            .send(vec![answer("scope", &["every client"]), answer("style", &["strict"])])
            .expect("tool waits for first client");
    });

    let output = AskTool::with_policy(AskPolicy::Recommended)
        .execute(two_questions(), context(session))
        .await
        .expect("first client resolves ask");
    client1.await.expect("client1 task");

    let metadata = output.metadata.expect("answers travel in metadata");
    let answers = metadata["answers"].as_array().expect("answers array");
    assert_eq!(answers[0]["auto_resolved"], json!(false));
    assert_eq!(answers[0]["selected"], json!(["every client"]));

    ask_bridge::clear(session, token1);
    ask_bridge::clear_all();
}

#[tokio::test]
async fn dual_client_ask_prefers_turn_owner_and_falls_back_when_owner_absent() {
    let _bridge = bridge_guard();
    let session = "ask-turn-owner-routing";
    ask_bridge::clear_all();

    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token_a = ask_bridge::install_for_connection(session, "conn-a", tx_a);
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token_b = ask_bridge::install_for_connection(session, "conn-b", tx_b);

    // Client A owns the active turn while Client B is a newer idle attachment:
    // the ask prompt must reach Client A rather than Client B.
    let turn_a = crate::tool::acp_session::claim_turn(session, Some("conn-a"));
    // Even if a sibling ACP connection subscribes and disconnects during Client A's
    // turn, Client A keeps turn ownership.
    let (acp_tx, _acp_rx) = tokio::sync::mpsc::unbounded_channel();
    let acp_token = crate::tool::acp_session::install_with_version(
        session,
        "conn-acp",
        acp_tx,
        Some(2),
        crate::tool::acp_session::Detail::None,
    );
    crate::tool::acp_session::clear(session, acp_token);

    let owner_responder = tokio::spawn(async move {
        let prompt = rx_a.recv().await.expect("turn owner receives ask");
        prompt
            .response_tx
            .send(vec![answer("scope", &["daemon only"]), answer("style", &["lenient"])])
            .expect("tool waits for owner");
        rx_a
    });

    let output = AskTool::with_policy(AskPolicy::Recommended)
        .execute(two_questions(), context(session))
        .await
        .expect("turn owner resolves ask");
    let _rx_a = owner_responder.await.expect("owner task");
    assert!(
        rx_b.try_recv().is_err(),
        "idle newer client must not steal ask from the turn owner"
    );
    let answers = output.metadata.expect("metadata")["answers"]
        .as_array()
        .expect("answers")
        .clone();
    assert_eq!(answers[0]["selected"], json!(["daemon only"]));

    // When the turn owner withdraws its ask installation, fallback routes to the
    // newest remaining live client (Client B).
    ask_bridge::clear(session, token_a);
    let fallback_responder = tokio::spawn(async move {
        let prompt = rx_b.recv().await.expect("remaining client receives fallback ask");
        prompt
            .response_tx
            .send(vec![answer("scope", &["every client"]), answer("style", &["strict"])])
            .expect("tool waits for fallback");
    });

    let fallback = AskTool::with_policy(AskPolicy::Recommended)
        .execute(two_questions(), context(session))
        .await
        .expect("fallback client resolves ask");
    fallback_responder.await.expect("fallback task");
    let fallback_answers = fallback.metadata.expect("metadata")["answers"]
        .as_array()
        .expect("answers")
        .clone();
    assert_eq!(fallback_answers[0]["selected"], json!(["every client"]));

    drop(turn_a);
    ask_bridge::clear(session, token_b);
    ask_bridge::clear_all();
}

#[tokio::test]
async fn turn_owner_disconnecting_mid_ask_fails_over_to_surviving_sibling_client() {
    let _bridge = bridge_guard();
    let session = "ask-mid-prompt-disconnect-failover";
    ask_bridge::clear_all();

    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token_a = ask_bridge::install_for_connection(session, "conn-a", tx_a);
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel::<AskPrompt>();
    let token_b = ask_bridge::install_for_connection(session, "conn-b", tx_b);
    let turn_a = crate::tool::acp_session::claim_turn(session, Some("conn-a"));

    // Client A receives the prompt first, then disconnects without answering
    // (dropping both prompt.response_tx and its ask registration). Client B
    // must receive the failover prompt and resolve the ask even under Error policy.
    let owner_disconnect = tokio::spawn(async move {
        let prompt = rx_a.recv().await.expect("turn owner receives initial ask");
        drop(prompt);
        ask_bridge::clear(session, token_a);
        drop(rx_a);
    });
    let sibling_answer = tokio::spawn(async move {
        let prompt = rx_b.recv().await.expect("surviving sibling receives failover ask");
        prompt
            .response_tx
            .send(vec![answer("scope", &["every client"]), answer("style", &["strict"])])
            .expect("tool waits for surviving sibling");
    });

    let output = AskTool::with_policy(AskPolicy::Error)
        .execute(two_questions(), context(session))
        .await
        .expect("surviving sibling answers after turn owner disconnects mid-ask");
    owner_disconnect.await.expect("owner disconnect task");
    sibling_answer.await.expect("sibling answer task");

    let answers = output.metadata.expect("metadata")["answers"]
        .as_array()
        .expect("answers")
        .clone();
    assert_eq!(answers[0]["selected"], json!(["every client"]));
    assert_eq!(answers[1]["selected"], json!(["strict"]));

    drop(turn_a);
    ask_bridge::clear(session, token_b);
    ask_bridge::clear_all();
}

#[test]
fn an_option_may_be_its_label_alone() {
    let request = |options: Value| {
        serde_json::from_value::<super::Input>(json!({"questions": [{"question": "Which?", "options": options}]}))
            .map(|input| input.into_request().unwrap().questions[0].options[1].label.clone())
            .map_err(|error| error.to_string())
    };
    assert_eq!(request(json!([{"label": "a"}, "b"])), Ok("b".to_string()));
    assert!(request(json!(["a", {"name": "b"}])).unwrap_err().contains("`name`"));
}
