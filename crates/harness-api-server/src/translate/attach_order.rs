//! Live events of a session never come before the reply that attached it.
//!
//! The daemon puts a connection on its new session first and answers the `state`
//! request behind it afterwards. What the running turn publishes in between
//! would go out for the session the connection just left, or for none, and a
//! client drops it. Those events wait for the reply.

use serde_json::Value;

use super::BridgeState;

/// The events of a running turn, and the daemon's note of the new session, which
/// it sends behind them.
const TURN_EVENTS: [&str; 16] = [
    "session",
    "text_delta",
    "text_done",
    "text_replace",
    "text_suffix_replace",
    "reasoning_delta",
    "reasoning_done",
    "tool_start",
    "tool_input",
    "tool_exec",
    "tool_done",
    "message_end",
    "retry_rollback",
    "turn_stopped",
    "done",
    "error",
];

impl BridgeState {
    /// The events to translate now that `event` arrived.
    pub fn in_attach_order(&mut self, event: Value) -> impl Iterator<Item = Value> + use<> {
        let kind = event["type"].as_str().unwrap_or("");
        let id = event["id"].as_u64();
        let answers = |attach: &super::support::PendingAttach| match kind {
            "history" => id == Some(attach.subscribe_id),
            "state" => id == Some(attach.state_id),
            "error" => id == Some(attach.subscribe_id) || id == Some(attach.state_id),
            _ => false,
        };
        let mut now = None;
        let mut after = Vec::new();
        if self.pending_attaches.iter().any(answers) {
            if kind == "history" {
                self.held_for_attach.get_or_insert_default();
            } else {
                let held = self.held_for_attach.take();
                if kind == "state" {
                    after.extend(held.into_iter().flatten());
                }
            }
            now = Some(event);
        } else if let Some(held) = &mut self.held_for_attach
            && (TURN_EVENTS.contains(&kind) || (kind == "history" && id == Some(0)))
            && !id.is_some_and(|id| {
                self.pending_control_done_ids.contains(&id)
                    || self.pending_simple.iter().any(|(pending, ..)| *pending == id)
            })
        {
            held.push(event);
        } else {
            now = Some(event);
        }
        now.into_iter().chain(after)
    }
}

#[cfg(test)]
mod tests {
    use crate::translate::{BridgeState, Outbound};
    use serde_json::{Value, json};

    /// What a client that attached to `s1` receives for `events`, whose ids
    /// `subscribe` and `state` stand for those of the attach.
    fn received(events: &[Value]) -> Vec<(String, String)> {
        let mut state = BridgeState::default();
        let sent = state.api_request_to_legacy(&json!({"req": "attach_session", "id": 1, "session_id": "s1"}));
        let sent_id = |kind: &str| {
            sent.iter().find_map(|sent| match sent {
                Outbound::Legacy(request) if request["type"] == kind => Some(request["id"].clone()),
                _ => None,
            })
        };
        let mut frames = Vec::new();
        for event in events {
            let mut event = event.clone();
            if let Some(id) = event["id"].as_str().and_then(sent_id) {
                event["id"] = id;
            }
            for event in state.in_attach_order(event) {
                frames.extend(state.legacy_event_to_api(&event));
            }
        }
        frames
            .into_iter()
            .map(|frame| serde_json::to_value(frame).expect("a frame"))
            .map(|frame| {
                let session = frame["session_id"].as_str().or(frame["session"]["session_id"].as_str());
                (
                    frame["ev"].as_str().unwrap_or("").to_string(),
                    session.unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    fn s1(kind: &str) -> (String, String) {
        (kind.to_string(), "s1".to_string())
    }

    #[test]
    fn a_running_turn_follows_the_reply_that_attached_its_session() {
        let history = json!({"type": "history", "id": "subscribe", "session_id": "s1", "messages": []});
        let state = json!({"type": "state", "id": "state", "session_id": "s1", "is_processing": true});
        let start = json!({"type": "tool_start", "id": "c1", "name": "bash"});
        let answered = json!({"type": "done", "id": "subscribe"});

        let events = [history.clone(), start.clone(), answered.clone(), state.clone()];
        assert_eq!(
            received(&events),
            [s1("attached"), s1("session_status"), s1("tool_start")]
        );

        // The turn may end before the reply. Its end is not lost either.
        let ended = json!({"type": "done", "id": 0});
        let events = [history, start, ended, answered, state];
        assert_eq!(received(&events).last(), Some(&s1("turn_done")));
    }

    #[test]
    fn a_refused_attach_is_answered_at_once() {
        let refused = json!({"type": "error", "id": "subscribe", "message": "not found"});
        assert_eq!(received(&[refused]).len(), 1);
    }
}
