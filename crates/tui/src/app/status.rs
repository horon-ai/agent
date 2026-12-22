//! Status line data and animation state.

use super::App;
use crate::statusline::{StatusData, UsageSnapshot};

impl App {
    /// The one-line status: what we are attached to and what it is doing.
    pub fn status_line(&self) -> String {
        self.status_parts().join(" · ")
    }

    /// The status line's parts, for a renderer that chooses its own separator
    /// and colours.
    pub fn status_parts(&self) -> Vec<String> {
        let mut parts = vec![self.description.clone()];
        if let Some(model) = &self.model {
            parts.push(model.clone());
        }
        if let Some(provider) = &self.provider {
            parts.push(provider.clone());
        }
        let state = if self.disconnected {
            "disconnected"
        } else if self.pending_turn {
            "running"
        } else {
            self.session_status.as_deref().unwrap_or("idle")
        };
        parts.push(state.to_string());
        parts
    }

    /// The state the status-line segments read.
    ///
    /// The clock is left empty here: the renderer fills it once per frame, so
    /// the app state never holds a time that goes stale.
    pub fn status_data(&self) -> StatusData<'_> {
        StatusData {
            spinner: self.spinner_glyph(),
            provider: self.provider.as_deref(),
            model: self.model.as_deref(),
            // The level the reader last chose shows at once, before the daemon
            // confirms it or a running turn lets it through: the key's effect
            // is what the line reports.
            effort: self
                .effort_after_turn
                .as_deref()
                .or(self.effort_requested.as_deref())
                .or(self.reasoning_effort.as_deref()),
            session_id: self.session_id.as_deref(),
            pending_turn: self.pending_turn,
            disconnected: self.disconnected,
            session_status: self.session_status.as_deref(),
            prompt: self.prompt_label(),
            cwd: self.cwd.as_deref(),
            home: self.home.as_deref(),
            tokens: self.tokens,
            tps: self.throughput.per_second(),
            capacity: self.capacity,
            usage: self.usage,
            cost: self.cost,
            resources: self.resources.text(),
            now: None,
            elapsed_ms: None,
            branch: None,
            language: self.language,
        }
    }

    /// Fold one usage report into the state the status line reads.
    ///
    /// The window and the estimate replace what was there, including with
    /// `None`: a report that names no window or no price is saying the daemon
    /// knows neither for the route in force, and an old figure would describe a
    /// model the client already left. The totals replace the running sum the
    /// token-usage events maintain whenever the report has any, because that
    /// report is the daemon's own accounting of the same calls; a report with
    /// none keeps the sum, since it is the newer of the two readings.
    pub fn usage(&mut self, snapshot: UsageSnapshot) {
        self.capacity = snapshot.context_window;
        self.cost = snapshot.cost;
        if snapshot.totals.is_some() {
            self.usage = snapshot.totals;
        }
    }

    /// Whether the screen animates on its own right now.
    ///
    /// Only a `full` preset draws a moving spinner: `reduced` leaves one still
    /// mark and `static` none. It turns for a turn in flight (not while a prompt
    /// is parked or the connection is lost), for the banner while the bridge
    /// redials, for a list still loading its rows, and for a side question
    /// still being answered; nothing else gives the loop a reason to add frames.
    pub fn animating(&self) -> bool {
        self.motion.turns()
            && (self.spinner_glyph().is_some()
                || (self.reconnecting && self.banner.is_some())
                || self.picker.as_ref().is_some_and(|picker| picker.is_loading())
                || self
                    .side
                    .as_ref()
                    .is_some_and(|side| !side.is_done() && side.failure().is_none()))
    }

    /// Whether the frame loop has to look for something by itself: the next
    /// spinner frame, or a result that does not wake it.
    pub(crate) fn is_watching(&self) -> bool {
        self.animating()
            || self.voice.phase() != crate::voice::Phase::Idle
            || self.voice.live.phase().is_active()
            || self.replay_plays()
            || crate::commands::shell::is_running()
            || crate::commands::update::is_running()
    }

    /// The spinner glyph the status segment draws, if any.
    ///
    /// Only a turn in flight animates, and only while the preset allows it: a
    /// prompt or a lost connection already says more than a turning mark, and
    /// `reduced` freezes on the first frame while `static` draws none.
    fn spinner_glyph(&self) -> Option<&'static str> {
        if !self.pending_turn || self.disconnected || self.prompt.is_some() || !self.running {
            return None;
        }
        self.motion.glyph(self.symbols, self.motion_frame)
    }
}
