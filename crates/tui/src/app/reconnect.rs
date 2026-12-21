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
    /// The bridge is dialling the server again: the banner says so until the
    /// connection comes back or the bridge gives up.
    pub(crate) fn reconnecting(&mut self) {
        self.reconnecting = true;
        self.banner = Some(crate::i18n::screen(self.language, crate::i18n::ScreenKey::BannerReconnecting).to_string());
    }

    /// The bridge gave up: the banner names the reason as the failure it is,
    /// and the transcript keeps it.
    pub(crate) fn reconnect_failed(&mut self, reason: String) {
        self.reconnecting = false;
        self.banner = Some(reason.clone());
        self.warn(reason);
    }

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
        self.reconnecting = false;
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
