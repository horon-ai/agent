//! A turn's end against the next prompt: a client that answers a terminal
//! event with its next message must find that turn closed.

use super::*;

/// A prompt sent the instant the previous turn's terminal event arrives must
/// not meet "Already processing a message". The request loop learns the turn
/// finished before the turn task waits for its idle state to be forwarded; the
/// next turn's task still waits for the agent the previous one keeps.
#[tokio::test]
async fn prompt_sent_right_after_done_is_not_busy() {
    let h = Harness::new();
    let mut editor = h.connect_v2(None, false).await;
    let mut events = Vec::new();
    for id in 10..16 {
        editor
            .send(json!({"type": "message", "id": id, "content": format!("turn {id}")}))
            .await;
        events.extend(
            editor
                .until(|event| matches!(event, ServerEvent::Done { id: done } if *done == id))
                .await,
        );
    }
    assert!(
        !events.iter().any(|event| matches!(
            event,
            ServerEvent::Error { message, .. } if message.contains("Already processing")
        )),
        "a prompt sent right after Done is accepted: {events:#?}"
    );
    for id in 10..16 {
        inserted_id(&events, id);
    }
    h.close(vec![editor]).await;
}
