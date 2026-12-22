use super::Agent;
use super::utils::git_state_for_dir;
use crate::logging;
use crate::session::EnvSnapshot;
use horon_agent_time::Timestamp;
use std::path::Path;

impl Agent {
    /// Set logging context for this agent's session/provider
    pub(super) fn set_log_context(&self) {
        logging::set_session(&self.session.id);
        // Log the profile this session actually talks to. `name()` is the
        // stable machine id for the provider class, which the multiplexing
        // slot reports as `OpenRouter` (a concrete runtime instance reports
        // `openrouter`); that slot also serves every direct OpenAI-compatible
        // profile, so it tagged DeepSeek sessions `prv:OpenRouter` /
        // `prv:openrouter` (issue #1286).
        logging::set_provider_info(&self.provider.display_name(), &self.provider.model());
    }

    /// Record the environment snapshot event without persisting it.
    ///
    /// Resume folds this event into the single commit it makes for the restored
    /// session. Every other caller persists right after it through
    /// [`Self::log_env_snapshot`], which keeps the immediate-save contract.
    pub(super) fn prepare_env_snapshot(&mut self, reason: &str) {
        if self.provisional_init_pending {
            return;
        }
        let snapshot = self.build_env_snapshot(reason);
        self.session.record_env_snapshot(snapshot.clone());
        if let Ok(json) = serde_json::to_string(&snapshot) {
            logging::info(&format!("ENV_SNAPSHOT {}", json));
        } else {
            logging::info("ENV_SNAPSHOT {}");
        }
    }

    /// Record the environment snapshot and persist it immediately.
    pub(super) fn log_env_snapshot(&mut self, reason: &str) {
        self.prepare_env_snapshot(reason);
        if !self.session.active_context().is_empty() {
            self.persist_session_best_effort("environment snapshot");
        }
    }

    fn build_env_snapshot(&self, reason: &str) -> EnvSnapshot {
        let working_dir = self.session.working_dir.clone();
        let working_git = working_dir.as_deref().map(Path::new).and_then(git_state_for_dir);
        let version = horon_agent_build_meta::version();
        EnvSnapshot {
            captured_at: Timestamp::now(),
            reason: reason.to_string(),
            session_id: self.session.id.clone(),
            working_dir,
            provider: self.provider.name().to_string(),
            model: self.provider.model().to_string(),
            horon_agent_version: version.to_string(),
            // What this binary was built from, not what its checkout holds now.
            horon_agent_git_hash: Some(horon_agent_build_meta::git_hash())
                .filter(|hash| *hash != "unknown")
                .map(str::to_string),
            horon_agent_git_dirty: Some(version.ends_with(", dirty)")),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            pid: std::process::id(),
            is_debug: self.session.is_debug,
            working_git,
        }
    }
}
