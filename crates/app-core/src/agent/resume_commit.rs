//! The deferred commit a restored session owes before it may take new work.
//!
//! A restore prepares the session in memory and hands back the saved transcript
//! first; the write that makes the restored state durable runs afterwards. Until
//! it lands the session is "owed" a commit. Every save of the owning [`Agent`]
//! goes through [`Agent::save_session`], so the first save after a restore *is*
//! that commit, and the process-wide registry lets server handlers that hold no
//! agent lock see whether a session still owes one.

use super::Agent;
#[cfg(test)]
use super::turn_execution::resume_probe;
use crate::logging;
use crate::message::ToolCall;
use crate::session::Session;
use crate::tool::bash::shell_dir;
use anyhow::Result;
use horon_agent_session_store::{StoreError, StoreErrorCode};
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Instant;

static OWED_RESUME_COMMITS: LazyLock<std::sync::Mutex<HashSet<String>>> =
    LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

fn owed_resume_commits() -> std::sync::MutexGuard<'static, HashSet<String>> {
    // Plain registry data: a panic while it is held leaves no half-applied
    // invariant, so recovering from the poison keeps later resumes working.
    OWED_RESUME_COMMITS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether a restored session still owes its resume commit.
pub(crate) fn resume_commit_owed(session_id: &str) -> bool {
    owed_resume_commits().contains(session_id)
}

/// The resume commit a restored session still owes.
///
/// Owning this value is owning the registry entry: dropping it (cleared,
/// replaced, or with its Agent) removes the id, so the registry never names a
/// session whose owner is gone.
#[derive(Debug)]
pub(crate) struct PendingResumeCommit {
    pub(crate) session_id: String,
    /// The resume environment event is part of the commit; a retried commit
    /// must not record it twice.
    pub(crate) env_snapshot_recorded: bool,
}

impl Drop for PendingResumeCommit {
    fn drop(&mut self) {
        owed_resume_commits().remove(&self.session_id);
    }
}

/// A resume commit failed; the session stays owed and the caller may retry.
#[derive(Debug)]
pub(crate) struct ResumeCommitFailed {
    pub(crate) session_id: String,
    /// Another process holds the session's log.
    in_use: bool,
}

impl std::fmt::Display for ResumeCommitFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.in_use {
            return write!(
                f,
                "session {} is open in another Horon process, such as a server with a terminal on it; \
                 send the message there, or close it and try again",
                self.session_id
            );
        }
        write!(f, "resumed session {} is not durable yet; retry", self.session_id)
    }
}

impl std::error::Error for ResumeCommitFailed {}

impl Agent {
    /// Open the barrier for the session just restored into this Agent.
    pub(super) fn begin_pending_resume(&mut self) {
        // Drop any earlier entry before registering, so its removal cannot
        // erase the new one when both name the same session.
        self.pending_resume = None;
        owed_resume_commits().insert(self.session.id.clone());
        self.pending_resume = Some(Box::new(PendingResumeCommit {
            session_id: self.session.id.clone(),
            env_snapshot_recorded: false,
        }));
    }

    /// Release the owed commit without writing it.
    pub(super) fn clear_pending_resume(&mut self) {
        self.pending_resume = None;
    }

    /// Persist the state a restored session prepared, and announce it once durable.
    ///
    /// Resume folds the environment event and the restored state into one commit,
    /// recording the event here (not while preparing) so its git probe runs after
    /// the attachment has delivered History. `session_start` is that commit's
    /// success signal: a failed save must not announce a session whose state did
    /// not land. The barrier stays closed on failure, because work on a
    /// non-durable restore is what this forbids.
    pub(crate) fn finish_resume_persistence(&mut self) -> Result<()> {
        self.save_in_its_folder(|agent| agent.commit_resume(Session::save))
    }

    /// [`Self::finish_resume_persistence`] through `save`.
    fn commit_resume(&mut self, save: fn(&mut Session) -> Result<()>) -> Result<()> {
        let Some(session_id) = self.pending_resume.as_ref().map(|pending| pending.session_id.clone()) else {
            return Ok(());
        };
        let env_snapshot_start = Instant::now();
        if let Some(pending) = self.pending_resume.as_mut()
            && !pending.env_snapshot_recorded
        {
            // Mark first: a failed save keeps the recorded event in memory, and the
            // retried commit must persist it once, not twice.
            pending.env_snapshot_recorded = true;
            self.prepare_env_snapshot("resume");
        }
        let env_snapshot_ms = env_snapshot_start.elapsed().as_millis();
        let save_start = Instant::now();
        let saved = save(&mut self.session);
        let save_ms = save_start.elapsed().as_millis();
        if let Err(err) = &saved {
            logging::error(&format!(
                "Failed to persist resumed session state for {}: {}",
                session_id, err
            ));
        }
        #[cfg(test)]
        resume_probe::note_save(&self.session.id, saved.is_ok());
        if let Err(error) = saved {
            // Keep refusing external work: the state this session needs is absent.
            let in_use = error
                .downcast_ref::<StoreError>()
                .is_some_and(|cause| cause.code == StoreErrorCode::Busy);
            return Err(error.context(ResumeCommitFailed { session_id, in_use }));
        }
        self.clear_pending_resume();
        #[cfg(test)]
        resume_probe::note_session_start(&self.session.id);
        self.fire_session_lifecycle_hook("session_start", "resume");
        logging::info(&format!(
            "[TIMING] restore_persist: session={}, env_snapshot={}ms, save={}ms",
            session_id, env_snapshot_ms, save_ms
        ));
        Ok(())
    }

    /// Save this Agent's session. While a resume commit is owed, the save is
    /// that commit: it writes the whole session, including the mutation that
    /// asked for it, and fires `session_start` once.
    pub(crate) fn save_session(&mut self) -> Result<()> {
        self.save_in_its_folder(|agent| {
            if agent.pending_resume.is_some() {
                return agent.finish_resume_persistence();
            }
            agent.session.save()
        })
    }

    /// Adopt linear metadata-only edits written by another process (`horon
    /// session move` or `rename`) before an attach, turn start, or save runs, so
    /// pre-turn hooks, MCP tools, and memory contexts see the new folder right away.
    pub(crate) fn sync_outside_metadata(&mut self) {
        let folder = self.session.working_dir.clone();
        match self.session.sync_outside_metadata() {
            Ok(true) if self.session.working_dir != folder => {
                self.working_dir_changed();
            }
            Ok(_) => {}
            Err(error) => {
                logging::warn(&format!(
                    "Could not check outside metadata edits for {}: {error:#}",
                    self.session.id
                ));
            }
        }
    }

    /// Run `save`, then go on in the folder the session has: `horon session
    /// move` may have given it another one since it was read.
    fn save_in_its_folder(&mut self, save: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        self.sync_outside_metadata();
        shell_dir::store(&mut self.session);
        let folder = self.session.working_dir.clone();
        let saved = save(self);
        if self.session.working_dir != folder && self.working_dir_changed() && saved.is_ok() {
            // A concurrent move landed between `sync_outside_metadata` and
            // `save` on a 0-message session and rewrote `messages[0]`: flush it
            // now so the session is not left dirty for `release_idle_writer`.
            return self.session.save();
        }
        saved
    }

    /// Save what the next model request is built from, without waiting for the
    /// disk to confirm it.
    ///
    /// The records are in the log when this returns, and the session's writer
    /// confirms them while the model answers. Nothing the turn does outside the
    /// session, and nothing it reports as done, comes before that: a tool that
    /// changes anything runs after [`Self::save_before_calls`], and the turn ends
    /// with [`Self::confirm_conversation`].
    pub(crate) fn save_session_ahead(&mut self) -> Result<()> {
        self.save_in_its_folder(|agent| {
            if agent.pending_resume.is_some() {
                // A `session_start` hook acts outside the session on the strength of
                // this commit, so with one configured the disk confirms it first.
                let confirmed = crate::hooks::hook_configured("session_start");
                return agent.commit_resume(if confirmed { Session::save } else { Session::save_ahead });
            }
            agent.session.save_ahead()
        })
    }

    /// Save an answer that asks for `calls`, before any of them runs.
    ///
    /// What a tool changes must not be there after a power cut that took the
    /// record of who asked for it, so this waits for the disk unless every call
    /// only looks at something.
    pub(super) fn save_before_calls(&mut self, calls: &[ToolCall]) -> Result<()> {
        let only_looks = |call: &ToolCall| {
            self.registry
                .declared_effects_for_input_sync(&call.name, &call.input)
                .is_some_and(|effects| effects.parallel_safe())
        };
        if !calls.is_empty() && calls.iter().all(only_looks) {
            self.save_session_ahead()
        } else {
            self.save_session()
        }
    }

    /// Wait for the saves this turn did not wait for. `false` when one of them
    /// cannot be confirmed.
    pub(super) fn confirm_conversation(&mut self) -> bool {
        match self.session.confirm_saves() {
            Ok(()) => true,
            Err(error) => {
                logging::error(&format!("Session {} is not saved: {error:#}", self.session.id));
                false
            }
        }
    }
}
