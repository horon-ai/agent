//! IS-12: prompts this connection sends while its previous prompt is still
//! being processed.
//!
//! The protocol forbids rejecting a prompt only because foreground work is
//! active (prompt-lifecycle "Prompts during active work"). The daemon already
//! queues a v2 `message` behind another surface's turn and lets it be
//! withdrawn; it refuses only a second `message` from the same connection
//! while that connection's own prompt is processing. So the adapter holds such
//! a prompt itself: it waits, in the order the prompts arrived, until the
//! session takes its next prompt, and only then sends its `message`. Its
//! response stays pending until insertion, as for any prompt.
//!
//! A held prompt has not reached the daemon, so a `$/cancel_request`, a
//! `session/cancel` or a `session/close` answers it `-32800` and it is never
//! sent.

use super::super::*;
use super::state::V2Session;

/// How long a held prompt waits before it re-checks on its own. Every release
/// of the session's prompt wakes the waiters; this only bounds a release that
/// forgot to.
const RECHECK: Duration = Duration::from_millis(250);

/// How a held prompt left the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    /// The session took this prompt: it now owns `prompt_running`.
    Taken,
    /// A cancel reached the prompt before it was sent.
    Cancelled,
    /// The session closed before the prompt was sent.
    Closed,
}

/// The prompts waiting for their turn, oldest first.
#[derive(Debug, Default)]
pub(crate) struct HeldQueue {
    waiting: std::collections::VecDeque<u64>,
    next_ticket: u64,
}

/// One prompt's place in its session's queue. Dropping it gives the place up,
/// whether the prompt took the session or was refused before it could.
pub(crate) struct PromptTicket {
    v2: Arc<V2Session>,
    number: u64,
}

impl Drop for PromptTicket {
    fn drop(&mut self) {
        self.v2.held().waiting.retain(|waiting| *waiting != self.number);
        // The next prompt in line may go now, or re-check its own cancel.
        self.v2.changed();
    }
}

impl PromptTicket {
    /// Queue behind every prompt of the session that arrived earlier.
    pub(crate) fn take_a_number(v2: &Arc<V2Session>) -> Self {
        let mut held = v2.held();
        held.next_ticket += 1;
        let number = held.next_ticket;
        held.waiting.push_back(number);
        drop(held);
        Self {
            v2: Arc::clone(v2),
            number,
        }
    }

    pub(crate) fn is_for(&self, v2: &Arc<V2Session>) -> bool {
        Arc::ptr_eq(&self.v2, v2)
    }

    /// Take the session's prompt for this request, waiting behind every prompt
    /// that arrived earlier. Returns at once when nothing waits and no prompt
    /// of this connection is being processed.
    pub(crate) async fn wait(self, session: &DaemonSession, cancel: &CancelSignal) -> Hold {
        let mut changes = self.v2.subscribe_changes();
        loop {
            changes.mark_unchanged();
            if let Some(outcome) = self.settle(session, cancel) {
                return outcome;
            }
            tokio::select! {
                _ = changes.changed() => {}
                () = cancel.recorded() => {}
                () = tokio::time::sleep(RECHECK) => {}
            }
        }
    }

    /// Whether this prompt leaves the queue now, and how.
    fn settle(&self, session: &DaemonSession, cancel: &CancelSignal) -> Option<Hold> {
        if cancel.is_recorded() {
            Some(Hold::Cancelled)
        } else if self.v2.is_closed() {
            Some(Hold::Closed)
        } else if self.v2.held().waiting.front() == Some(&self.number) && try_take(session) {
            Some(Hold::Taken)
        } else {
            None
        }
    }
}

impl V2Session {
    /// The prompt this connection was processing is done: the next held
    /// prompt may take the session.
    pub(crate) fn prompt_released(&self, session: &DaemonSession) {
        session.prompt_running.store(false, Ordering::SeqCst);
        self.changed();
    }
}

fn try_take(session: &DaemonSession) -> bool {
    session
        .prompt_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}
