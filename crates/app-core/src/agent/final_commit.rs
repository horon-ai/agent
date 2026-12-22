//! How a run's session is kept, and what a closing one still writes.
//!
//! Every commit makes its originals durable first; the derived checkpoint and
//! catalog row follow when the session's writer is idle. `horon-agent run` ends
//! soon after its last commit, so its derived files wait for a pause, and a run
//! that ends before one leaves them to the next reader. That reader validates
//! the cached stamp against the log anyway and rebuilds once, which it would
//! have done regardless.

use super::Agent;
use crate::provider::Provider;
use crate::tool::Registry;
use anyhow::Result;
use std::sync::Arc;

impl Agent {
    /// Build an Agent for a one-shot run, whose derived files wait for a pause
    /// and are left to the next reader when the run ends first.
    ///
    /// A long-lived session must keep publishing between turns, because its next
    /// reader is a listing that should not pay a rebuild there.
    pub fn for_one_shot_run(provider: Arc<dyn Provider>, registry: Registry) -> Self {
        Self::for_one_shot_run_in(provider, registry, None)
    }

    /// Build an Agent for a one-shot run already bound to `working_dir`, so session
    /// bootstrap loads AGENTS.md, static prompt sources, skills, and memory once.
    pub fn for_one_shot_run_in(provider: Arc<dyn Provider>, registry: Registry, working_dir: Option<&str>) -> Self {
        let mut agent = Self::new_with_initial_working_dir(provider, registry, working_dir);
        agent.session.set_short_run(true);
        agent
    }

    /// Build an Agent for `horon-agent run --no-session`: nothing this run
    /// does is saved, journaled or left to resume.
    pub fn for_memory_only_run(provider: Arc<dyn Provider>, registry: Registry) -> Self {
        Self::for_memory_only_run_in(provider, registry, None)
    }

    /// Build an Agent for `horon-agent run --no-session` already bound to `working_dir`.
    pub fn for_memory_only_run_in(provider: Arc<dyn Provider>, registry: Registry, working_dir: Option<&str>) -> Self {
        let mut agent = Self::new_with_initial_working_dir(provider, registry, working_dir);
        agent.session.set_memory_only(true);
        crate::tool::register_session_memory_only(agent.session_id(), true);
        agent
    }

    /// Restore a stored session for a one-shot run, keeping the cache deferral.
    ///
    /// The run's message follows at once, so the restored state is saved with it:
    /// the first save after a restore is the resume commit. A restore swaps in a
    /// freshly loaded session, so the flag set by [`Agent::for_one_shot_run`] is
    /// applied to the session that runs the turn.
    pub fn restore_session_for_one_shot_run(&mut self, id: &str) -> Result<()> {
        self.prepare_restored_session(id, None)?;
        self.session.set_short_run(true);
        Ok(())
    }

    /// Write what a closing session still owes.
    pub(super) fn commit_close(&mut self, persisted: bool) {
        if persisted {
            self.persist_session_best_effort("session close state");
        }
        // The process may exit next, and these statistics are written beside the
        // turn; they had the whole close to finish, so this rarely waits.
        crate::model_usage::settle();
        crate::tool::edit_stats::settle();
    }
}
