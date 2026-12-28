//! The end of another client's turn while this connection's message waits.
//!
//! The daemon runs one turn of a session at a time and lets every attached
//! client watch it. A message sent during another client's turn starts its own
//! turn afterwards, so the first end this connection sees is not the end of the
//! turn it asked for. Reported as a plain `turn_done`, a caller took the other
//! client's answer for its own; `message_pending` tells the two apart.

use super::{ApiEvent, BridgeState, ServerFrame};
use serde_json::Value;

/// What is known of the turn that ran when this connection sent its message.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum PeerTurn {
    #[default]
    None,
    /// It runs before the turn of this connection's message.
    Ahead,
    /// It was cancelled. The daemon tells only its owner that it is over, so
    /// the first event of the next turn ends it here.
    Cancelled,
}

impl BridgeState {
    /// Whether the turn that ended as `id` is not the one this connection waits for.
    pub(super) fn ends_a_peer_turn(&self, id: u64) -> bool {
        self.observed_turn_active && self.pending_message_id.is_some_and(|own| own != id)
    }

    /// Whether another client's turn runs while this connection's message waits.
    pub(super) fn a_peer_turn_runs_first(&self) -> bool {
        self.pending_message_id.is_some() && self.peer_turn == PeerTurn::Ahead
    }

    /// Report the end of a turn that ran before this connection's message.
    pub(super) fn end_peer_turn(&mut self) -> Vec<ServerFrame> {
        let Some(session_id) = self.session_id.clone() else {
            return vec![];
        };
        self.peer_turn = PeerTurn::None;
        self.observed_turn_active = false;
        self.turn_stop_reported = false;
        self.activity_version += 1;
        let mut frames = self.finish_text();
        self.text_attempt.clear();
        frames.push(ServerFrame::event(ApiEvent::TurnDone {
            session_id,
            pending_soft_interrupts: self.pending_soft_interrupts_at_done.take(),
            message_pending: true,
        }));
        frames
    }

    /// Close a cancelled turn of another client before `event` of the next one.
    pub(super) fn end_cancelled_peer_turn(&mut self, event: &Value) -> Vec<ServerFrame> {
        let starts_the_next = match event["type"].as_str().unwrap_or("") {
            "text_delta" | "reasoning_delta" | "tool_start" => true,
            "done" | "error" => event["id"].as_u64() == self.pending_message_id,
            _ => false,
        };
        if self.peer_turn == PeerTurn::Cancelled && self.pending_message_id.is_some() && starts_the_next {
            self.end_peer_turn()
        } else {
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::translate::{BridgeState, Outbound};
    use serde_json::{Value, json};

    /// A connection that sent a message while another client's turn runs, and
    /// the id the daemon knows that message by.
    fn waiting() -> (BridgeState, u64) {
        let mut state = BridgeState {
            session_id: Some("s1".into()),
            ..BridgeState::default()
        };
        state.legacy_event_to_api(&json!({"type": "text_delta", "text": "theirs"}));
        let sent = state.api_request_to_legacy(&json!({
            "req": "send_message", "id": 1, "session_id": "s1", "content": "mine",
        }));
        let Outbound::Legacy(message) = &sent[0] else {
            panic!("the message goes to the daemon: {sent:?}");
        };
        let id = message["id"].as_u64().expect("a message id");
        (state, id)
    }

    /// The `message_pending` flag of each `turn_done` that `events` cause.
    fn ends(state: &mut BridgeState, events: &[Value]) -> Vec<bool> {
        events
            .iter()
            .flat_map(|event| state.legacy_event_to_api(event))
            .map(|frame| serde_json::to_value(frame).expect("a frame"))
            .inspect(|frame| assert_ne!(frame["ev"], "error", "another client's failure is not ours"))
            .filter(|frame| frame["ev"] == "turn_done")
            .map(|frame| frame["message_pending"] == true)
            .collect()
    }

    #[test]
    fn the_end_of_another_clients_turn_is_told_apart() {
        let answer = json!({"type": "text_delta", "text": "ours"});
        for theirs in [
            vec![json!({"type": "done", "id": 0})],
            vec![
                json!({"type": "turn_stopped", "reason": "failure", "message": "no"}),
                json!({"type": "error", "id": 0, "message": "no"}),
            ],
            // The daemon reports no end of a cancelled turn to other clients.
            vec![json!({"type": "turn_stopped", "reason": "interrupted", "message": "stopped"})],
        ] {
            let (mut state, id) = waiting();
            let mut events = theirs.clone();
            events.extend([answer.clone(), json!({"type": "done", "id": id})]);
            assert_eq!(ends(&mut state, &events), [true, false], "{theirs:?}");
        }
    }

    #[test]
    fn a_question_of_another_clients_turn_is_told_apart() {
        let (mut state, _) = waiting();
        let asked = json!({"type": "approval_pending", "request_id": "r1", "action": "bash"});
        let marked = |state: &mut BridgeState| {
            let frame = serde_json::to_value(&state.legacy_event_to_api(&asked)[0]).expect("a frame");
            frame["message_pending"] == true
        };
        assert!(marked(&mut state));
        state.legacy_event_to_api(&json!({"type": "done", "id": 0}));
        assert!(!marked(&mut state), "our own turn asks now");
    }

    #[test]
    fn a_message_that_waits_for_nobody_ends_once() {
        let mut state = BridgeState {
            session_id: Some("s1".into()),
            ..BridgeState::default()
        };
        let sent = state.api_request_to_legacy(&json!({
            "req": "send_message", "id": 1, "session_id": "s1", "content": "mine",
        }));
        let Outbound::Legacy(message) = &sent[0] else {
            panic!("the message goes to the daemon: {sent:?}");
        };
        let events = [
            json!({"type": "text_delta", "text": "ours"}),
            json!({"type": "done", "id": message["id"]}),
        ];
        assert_eq!(ends(&mut state, &events), [false]);
    }
}
