use super::Session;
use super::event_commit::Pace;
use super::storage_paths::session_path;
use anyhow::{Result, bail};
use std::path::Path;
static SAVE_GATE: std::sync::Mutex<(usize, bool)> = std::sync::Mutex::new((0, false));
static SAVES_FINISHED: std::sync::Condvar = std::sync::Condvar::new();
/// One save a shutdown waits for.
pub(super) struct SaveGuard;
impl SaveGuard {
    /// Keep a save open that has entered already, past its own answer.
    pub(super) fn extend() -> Self {
        SAVE_GATE.lock().unwrap_or_else(|e| e.into_inner()).0 += 1;
        Self
    }

    fn enter() -> Result<Self> {
        let mut gate = SAVE_GATE.lock().map_err(|_| anyhow::anyhow!("save gate poisoned"))?;
        if gate.1 {
            bail!("session shutdown drain has started");
        }
        gate.0 += 1;
        Ok(Self)
    }
}
impl Drop for SaveGuard {
    fn drop(&mut self) {
        let mut gate = SAVE_GATE.lock().unwrap_or_else(|e| e.into_inner());
        gate.0 = gate.0.saturating_sub(1);
        SAVES_FINISHED.notify_all();
    }
}
/// Stop accepting saves and wait until every commit is durable, without polling.
pub fn drain_saves_for_shutdown(timeout: std::time::Duration) -> bool {
    let mut gate = SAVE_GATE.lock().unwrap_or_else(|e| e.into_inner());
    gate.1 = true;
    match SAVES_FINISHED.wait_timeout_while(gate, timeout, |gate| gate.0 != 0) {
        Ok((gate, _)) => gate.0 == 0,
        Err(_) => false,
    }
}
impl Session {
    pub fn strip_all_images(&mut self) -> usize {
        self.provider_messages();
        self.event_state.strip_images = true;
        let mut contents = self
            .provider_messages_cache
            .iter_mut()
            .map(|m| &mut m.content)
            .collect::<Vec<_>>();
        let stripped = horon_agent_compaction_core::strip_all_images_in_contents(&mut contents);
        self.mark_memory_profile_dirty();
        stripped
    }
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let started = std::time::Instant::now();
        let result = Self::load_event_path(path);
        if let Ok(session) = &result {
            let log_bytes = session
                .event_log_path()
                .ok()
                .and_then(|path| std::fs::metadata(path).ok())
                .map(|m| m.len())
                .unwrap_or(0);
            if super::load_telemetry::note_load(started.elapsed(), log_bytes).should_log() {
                crate::logging::info(&format!(
                    "session_load: id={}, active_messages={}, log_bytes={}, elapsed_ms={}",
                    session.id,
                    session.active_context().len(),
                    log_bytes,
                    started.elapsed().as_millis()
                ));
            }
        }
        result
    }
    pub fn load(session_id: &str) -> Result<Self> {
        let id = horon_agent_session_store::SessionId::parse(session_id)?;
        let events = super::event_store::paths()?.events_log(&id)?;
        let path = if events.try_exists()? {
            events
        } else {
            session_path(session_id)?
        };
        let session = Self::load_from_path(&path)?;
        anyhow::ensure!(
            session.id == session_id,
            "session identity mismatch: requested {session_id}, found {}",
            session.id
        );
        Ok(session)
    }
    pub fn load_startup_stub(session_id: &str) -> Result<Self> {
        let id = horon_agent_session_store::SessionId::parse(session_id)?;
        let paths = super::event_store::paths()?;
        let events = paths.events_log(&id)?;
        let mut session = if events.try_exists()? {
            let loaded = Self::load_startup_stub_events(paths, id)?;
            anyhow::ensure!(
                loaded.id == session_id,
                "session identity mismatch: requested {session_id}, found {}",
                loaded.id
            );
            loaded
        } else {
            Self::load(session_id)?
        };
        session.strip_transcript_for_remote_client();
        Ok(session)
    }
    /// Resolve the lightweight client's directory without repairing a session
    /// that another process is writing. The fallback returns only metadata;
    /// it cannot be promoted to a saveable session.
    pub fn lightweight_working_directory(session_id: &str) -> Result<Option<String>> {
        use horon_agent_session_store::{SessionId, StoreError, StoreErrorCode, full_scan};

        match Self::load_startup_stub(session_id) {
            Ok(stub) => return Ok(stub.working_dir),
            Err(error)
                if error
                    .downcast_ref::<StoreError>()
                    .is_some_and(|err| err.code == StoreErrorCode::Busy) => {}
            Err(error) => return Err(error),
        }

        let paths = super::storage_paths::store_paths()?;
        let id = SessionId::parse(session_id)?;
        let head = super::event_store::selected(&paths, &id)?;
        // The reader only applies newline-complete, validated records. An
        // incomplete last line can be the live writer's next append; a bad
        // complete line is still a hard error. No caches or originals change.
        let report = full_scan(&paths, &id)?;
        anyhow::ensure!(!report.events.is_empty(), "no complete session events");
        let graph = super::event_store::graph_from_scan(&paths, &id, report)?;
        let projection = graph.replay(head.as_ref())?;
        anyhow::ensure!(
            head == super::event_store::selected(&paths, &id)?,
            "selected session head changed while reading"
        );
        Ok(projection.metadata().working_dir.clone())
    }

    pub fn load_for_remote_startup(session_id: &str) -> Result<Self> {
        let loaded = Self::load(session_id)?;
        let mut session = loaded.history_snapshot()?;
        session.event_state = loaded.event_state;
        session.event_state.active_start = 0;
        session.event_state.prefix_usage = None;
        session.event_state.prefix_visible = 0;
        session.event_state.auxiliary_stripped = true;
        session.env_snapshots.clear();
        session.memory_injections.clear();
        session.replay_events.clear();
        session.reset_persist_state(true);
        Ok(session)
    }
    pub fn save(&mut self) -> Result<()> {
        self.save_inner(false, Pace::Confirmed)
    }
    pub fn save_prepared(&mut self) -> Result<()> {
        self.save_inner(true, Pace::Confirmed)
    }
    /// Save without waiting for the disk to confirm it.
    ///
    /// The records are in the log when this returns, so every reader sees them
    /// and only a power cut can still take them away. The session's writer
    /// confirms them next, ahead of anything else it does for this session.
    ///
    /// For state whose loss would lose nothing but itself. Call
    /// [`Self::confirm_saves`], or save as usual, before reporting the state as
    /// kept or doing something outside the session on account of it.
    pub fn save_ahead(&mut self) -> Result<()> {
        self.save_inner(false, Pace::Ahead)
    }
    /// Wait until every save this session answered is durable.
    ///
    /// # Errors
    /// The error of a confirmation that failed twice. A later save or call tries
    /// it again.
    pub fn confirm_saves(&mut self) -> Result<()> {
        if !self.event_state.unconfirmed {
            return Ok(());
        }
        if let Some(writer) = &self.event_state.writer {
            writer.call(|_| Ok(()))?;
        }
        self.event_state.unconfirmed = false;
        Ok(())
    }
    fn save_inner(&mut self, force: bool, pace: Pace) -> Result<()> {
        let _guard = SaveGuard::enter()?;
        self.save_events(force, pace)
    }
}
// Obsolete snapshot writer retained only to construct/check legacy fixtures.
#[cfg(test)]
impl Session {}
