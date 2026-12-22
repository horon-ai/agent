//! Hands the model the errors a language server found in files it changed.

use super::Agent;
use super::interrupts::{InFlightGuard, reborrow_in_flight};
use crate::tool::edit_diagnostics;
use horon_agent_agent_runtime::SoftInterruptSource;
use std::time::Duration;

/// How long the end of a turn waits for the check of its last changes.
const LAST_CHECK_LIMIT: Duration = Duration::from_millis(1500);

impl Agent {
    /// Queue the new errors for the next request.
    pub(super) fn queue_edit_errors(&self) {
        if let Some(errors) = edit_diagnostics::take(self.session_id()) {
            self.queue_soft_interrupt(errors, Vec::new(), false, SoftInterruptSource::System);
        }
    }

    /// Give the checks of a turn that is about to end a moment to finish.
    pub(super) async fn await_edit_checks(&mut self) {
        if !self.is_graceful_shutdown() {
            edit_diagnostics::settle(&self.session.id, LAST_CHECK_LIMIT).await;
        }
    }

    /// Whether the turn goes on because its last changes left new errors, which
    /// are then part of the next request.
    pub(super) async fn goes_on_with_edit_errors(&mut self, in_flight: &mut Option<&mut InFlightGuard>) -> bool {
        self.await_edit_checks().await;
        edit_diagnostics::has_new(self.session_id())
            && !self
                .inject_soft_interrupts(reborrow_in_flight(in_flight))
                .await
                .is_empty()
    }
}

#[cfg(test)]
#[path = "edit_errors_tests.rs"]
mod tests;
