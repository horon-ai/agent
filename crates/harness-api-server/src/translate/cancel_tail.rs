//! What the daemon still sends for a cancelled turn after that turn ended.
//!
//! A cancelled turn closes twice on the wire: with its own `done` (or `error`),
//! then with the cancel's `interrupted` and a second `done` for the same
//! message. A client answers the first one with its next prompt, so the second
//! pair arrives inside that next turn and must not stop or end it.

#[derive(Debug, Default)]
pub(super) struct CancelTail {
    /// A cancel stopped the running turn and its `interrupted` is still due.
    due: bool,
    /// The message whose turn ended before that `interrupted`.
    ended: Option<u64>,
}

impl CancelTail {
    /// The daemon announced that a cancel stops the running turn.
    pub(super) fn turn_cancelled(&mut self) {
        *self = Self { due: true, ended: None };
    }

    /// The turn of `message` ended.
    pub(super) fn turn_ended(&mut self, message: Option<u64>) {
        self.ended = message.filter(|_| self.due);
        self.due = self.ended.is_some();
    }

    /// Whether this `interrupted` belongs to a turn that already ended.
    pub(super) fn takes_interrupted(&mut self) -> bool {
        std::mem::take(&mut self.due) && self.ended.is_some()
    }

    /// Whether this `done` repeats the end of a turn that already ended.
    pub(super) fn takes_done(&mut self, id: u64) -> bool {
        self.ended.take_if(|ended| *ended == id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use crate::translate::{BridgeState, Outbound};
    use serde_json::{Value, json};

    /// Send one prompt and return the id the daemon knows it by.
    fn prompt(state: &mut BridgeState) -> u64 {
        let sent = state.api_request_to_legacy(&json!({
            "req": "send_message", "id": 1, "session_id": "s1", "content": "hi",
        }));
        let [Outbound::Legacy(message)] = &sent[..] else {
            panic!("expected one daemon request")
        };
        let id = message["id"].as_u64().unwrap();
        events(state, json!({"type": "ack", "id": id}));
        id
    }

    fn events(state: &mut BridgeState, event: Value) -> Vec<String> {
        state
            .legacy_event_to_api(&event)
            .iter()
            .map(|frame| serde_json::to_value(frame).unwrap()["ev"].as_str().unwrap().to_string())
            .collect()
    }

    fn cancelled() -> Value {
        json!({"type": "turn_stopped", "reason": "interrupted", "message": "cancelled"})
    }

    #[test]
    fn the_tail_of_a_cancelled_turn_does_not_touch_the_next_turn() {
        let mut state = BridgeState {
            session_id: Some("s1".into()),
            ..BridgeState::default()
        };
        let first = prompt(&mut state);
        assert_eq!(events(&mut state, cancelled()), ["turn_stopped"]);
        assert_eq!(events(&mut state, json!({"type": "done", "id": first})), ["turn_done"]);

        let second = prompt(&mut state);
        assert!(events(&mut state, json!({"type": "interrupted"})).is_empty());
        assert!(events(&mut state, json!({"type": "done", "id": first})).is_empty());
        assert_eq!(events(&mut state, json!({"type": "done", "id": second})), ["turn_done"]);
    }

    #[test]
    fn a_cancel_that_ends_the_turn_itself_is_still_reported() {
        let mut state = BridgeState {
            session_id: Some("s1".into()),
            ..BridgeState::default()
        };
        for _ in 0..2 {
            let id = prompt(&mut state);
            assert_eq!(events(&mut state, cancelled()), ["turn_stopped"]);
            assert_eq!(events(&mut state, json!({"type": "interrupted"})), ["session_status"]);
            assert_eq!(events(&mut state, json!({"type": "done", "id": id})), ["turn_done"]);
        }
    }
}
