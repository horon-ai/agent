//! A session that arrives from another machine.
use super::{Session, event_store, session_path};
use anyhow::Result;
use horon_agent_session_store as store;

impl Session {
    /// Save this whole transcript, which another machine recorded, as the next
    /// state of the session here.
    ///
    /// A machine the session has been on before keeps its log, and the log gains
    /// what is new. Messages are told apart by their ids, so the two copies share
    /// everything up to the point where they part.
    ///
    /// # Errors
    /// The copy here cannot be read, or the save fails. The log is unchanged then.
    pub fn save_arrival(&mut self) -> Result<()> {
        let paths = event_store::paths()?;
        // This may be the first session here.
        horon_agent_platform::create_private_dir(paths.root(), true)?;
        let id = store::SessionId::parse(&self.id)?;
        if paths.events_log(&id)?.try_exists()? || session_path(&self.id)?.try_exists()? {
            self.event_state = Self::load(&self.id)?.event_state;
            // The arriving copy holds every message, not only those after the
            // last summary.
            self.event_state.active_start = 0;
            self.event_state.prefix_usage = None;
            self.event_state.prefix_visible = 0;
            self.reset_persist_state(true);
        }
        self.mark_messages_full_dirty();
        self.save_prepared()
    }
}
