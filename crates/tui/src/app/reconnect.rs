//! The connection coming back after the server restarted.
//!
//! An explicit server reload closes the socket
//! for the handoff, and the client first reports that as a lost connection.
//! When the bridge has attached to the same session again, the client takes
//! that back: the banner and the failure exit code go, the stored conversation
//! is redrawn because turns may have ended while the socket was closed, and
//! what the user had already queued for the next turn stays queued.

use super::App;
use crate::sdk_bridge::AttachedSession;

/// The line the transcript keeps for the return.
pub(crate) const RECONNECTED: &str = "reconnected: the server restarted and this session continues";

/// The line for a session the restarted server no longer knew.
pub(crate) const REPLACED: &str =
    "reconnected: the server restarted; the session had stored nothing yet, so a new one started in the same directory";

impl App {
    /// Attach to the session the bridge reached again after a closed connection.
    ///
    /// `replaced` says the harness no longer had the session, which happens
    /// only to one that never stored a message, so the bridge opened a new one.
    pub(crate) fn reconnected(&mut self, session: AttachedSession, working_dir: Option<String>, replaced: bool) {
        // The queue is the user's own, written for this same session, and an
        // attach clears it because it normally means another session.
        let queue = std::mem::take(&mut self.queue);
        // An `esc` or an empty `enter` pressed before the connection went still
        // says what becomes of the steers; an attach forgets it.
        let turn_end = self.turn_end.take();
        // A replaced session never held the messages steered into the old one.
        self.steers_before_reconnect(replaced);
        self.attach_session(session, replaced);
        self.queue = queue;
        // The redraw cleared the waiting rows; each queued message gets its
        // own back, so the row it is drawn from is there when it is sent.
        for message in &self.queue {
            self.transcript.push_queued(message.display.clone());
        }
        self.apply_session_directory(working_dir.as_deref());
        self.disconnected = false;
        self.banner = None;
        self.exit_code = 0;
        let line = if replaced { REPLACED } else { RECONNECTED };
        self.transcript.push_live_notice(line.to_string());
        // The same session: what the restarted harness still holds of this
        // client's steers is taken back and sent again, or handed to the
        // editor when the user had stopped the turn.
        if !replaced {
            self.steers_after_reconnect(turn_end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Message;
    use crate::transcript::Item;
    use horon_agent_sdk::HistoryMessage;

    fn stored(session_id: &str, answer: &str) -> AttachedSession {
        AttachedSession {
            description: format!("socket · {session_id}"),
            session_id: session_id.to_string(),
            status: "idle".to_string(),
            model: Some("model-a".to_string()),
            effort: None,
            title: None,
            history: vec![HistoryMessage {
                role: "assistant".to_string(),
                content: answer.to_string(),
                response_stats: None,
                answer: None,
                message_id: Some("m1".to_string()),
                tool: None,
            }],
        }
    }

    #[test]
    fn reconnect_after_a_reload_restores_the_session_and_keeps_the_queue() {
        let (_sender, receiver) = std::sync::mpsc::channel();
        let mut app = App::new("socket · s1".to_string(), receiver);
        app.queue.push(Message {
            text: "next".to_string(),
            display: "next".to_string(),
        });
        app.disconnect("the harness connection closed");
        assert!(app.disconnected);
        assert_eq!(app.exit_code, 1);

        app.reconnected(stored("s1", "the answer the turn finished with"), None, false);

        assert!(!app.disconnected, "the client must be usable again");
        assert_eq!(app.banner, None);
        assert_eq!(app.exit_code, 0, "a session that came back is not a failure");
        assert_eq!(app.session_id.as_deref(), Some("s1"));
        assert_eq!(app.queue.len(), 1, "what the user queued is still queued");
        let items = app.transcript.items();
        assert!(
            items
                .iter()
                .any(|item| matches!(item, Item::Assistant(text) if text == "the answer the turn finished with")),
            "the stored conversation is redrawn: {items:?}"
        );
    }
}
