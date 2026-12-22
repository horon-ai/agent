use super::Session;
use super::storage_paths::session_path;
use anyhow::{Result, bail};
use std::path::Path;
static SAVE_GATE: std::sync::Mutex<(usize, bool)> = std::sync::Mutex::new((0, false));
static SAVES_FINISHED: std::sync::Condvar = std::sync::Condvar::new();
struct SaveGuard;
impl SaveGuard {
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
/// Stop accepting saves and wait for every real commit reply, without polling.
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
    /// The directory a saved session works in, read without its transcript.
    pub fn lightweight_working_directory(session_id: &str) -> Result<Option<String>> {
        Ok(Self::load_startup_stub(session_id)?.working_dir)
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
        self.save_inner(false)
    }
    pub fn save_prepared(&mut self) -> Result<()> {
        self.save_inner(true)
    }
    fn save_inner(&mut self, force: bool) -> Result<()> {
        let _guard = SaveGuard::enter()?;
        self.save_events(force)
    }
}
// Obsolete snapshot writer retained only to construct/check legacy fixtures.
#[cfg(test)]
impl Session {}
