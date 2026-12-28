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
        // The turn may have ended while nobody listened, which its last answer
        // then says.
        self.cut_off &= !replaced && session.history.last().is_none_or(|row| row.response_stats.is_none());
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
        let key = if replaced {
            crate::i18n::ScreenKey::NoticeReconnectedReplaced
        } else {
            crate::i18n::ScreenKey::NoticeReconnected
        };
        self.transcript
            .push_live_notice(crate::i18n::screen(self.language, key).to_owned());
        // The same session: what the restarted harness still holds of this
        // client's steers is taken back and sent again, or handed to the
        // editor when the user had stopped the turn.
        if !replaced {
            self.steers_after_reconnect(turn_end);
        }
    }

    /// The harness has nothing to continue: a server that crashed, unlike one
    /// that was reloaded, keeps no note of what it was doing.
    pub(crate) fn nothing_goes_on(&mut self) {
        if std::mem::take(&mut self.cut_off) && !self.pending_turn && self.session_status.as_deref() != Some("running")
        {
            let key = crate::i18n::ScreenKey::NoticeWorkCutOff;
            self.warn(crate::i18n::screen(self.language, key));
        }
    }

    /// The turn the restart cut off runs again, so the screen shows a turn.
    pub(crate) fn going_on(&mut self) {
        self.cut_off = false;
        self.pending_turn = true;
        self.transcript.begin_turn();
        self.session_status = Some("generating".to_string());
    }
}
