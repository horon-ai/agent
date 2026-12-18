use super::{Agent, HORON_AGENT_REPO_SOURCE_STATE, WORKING_GIT_STATE_CACHE};
use crate::logging;
use crate::session::{EnvSnapshot, GitState};
use horon_agent_time::Timestamp;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EnvSnapshotDetail {
    Minimal,
    Full,
}

pub(super) fn cached_git_state_for_dir(
    dir: &Path,
    git_state_for_dir: impl Fn(&Path) -> Option<GitState>,
) -> Option<GitState> {
    let cache_key = dir.to_path_buf();
    if let Ok(cache) = WORKING_GIT_STATE_CACHE.lock()
        && let Some(state) = cache.get(&cache_key)
    {
        return state.clone();
    }

    let state = git_state_for_dir(dir);
    if let Ok(mut cache) = WORKING_GIT_STATE_CACHE.lock() {
        cache.insert(cache_key, state.clone());
    }
    state
}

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
        let snapshot = self.build_env_snapshot(reason, self.env_snapshot_detail());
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

    pub(super) fn env_snapshot_detail(&self) -> EnvSnapshotDetail {
        if self.session.visible_conversation_message_count() == 0 {
            EnvSnapshotDetail::Minimal
        } else {
            EnvSnapshotDetail::Full
        }
    }

    pub(super) fn build_env_snapshot(&self, reason: &str, detail: EnvSnapshotDetail) -> EnvSnapshot {
        let (horon_agent_git_hash, horon_agent_git_dirty) = match detail {
            EnvSnapshotDetail::Full => HORON_AGENT_REPO_SOURCE_STATE.clone(),
            EnvSnapshotDetail::Minimal => (None, None),
        };

        let working_dir = self.session.working_dir.clone();
        let working_git = match detail {
            EnvSnapshotDetail::Full => working_dir
                .as_deref()
                .and_then(|dir| cached_git_state_for_dir(Path::new(dir), super::utils::git_state_for_dir)),
            EnvSnapshotDetail::Minimal => None,
        };

        EnvSnapshot {
            captured_at: Timestamp::now(),
            reason: reason.to_string(),
            session_id: self.session.id.clone(),
            working_dir,
            provider: self.provider.name().to_string(),
            model: self.provider.model().to_string(),
            horon_agent_version: horon_agent_build_meta::version().to_string(),
            horon_agent_git_hash,
            horon_agent_git_dirty,
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            pid: std::process::id(),
            is_debug: self.session.is_debug,
            working_git,
        }
    }
}
