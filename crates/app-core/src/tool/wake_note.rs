//! What a tool result says about the end of background work.
//!
//! The daemon wakes an agent and shows notices for as long as it runs
//! (`server/background_tasks.rs`). `horon run` and `horon repl` deliver the same
//! wakes to their own agent ([`ProcessWakes`](crate::agent::ProcessWakes)), but
//! the process ends with its answer, and work nobody waits for ends with it.

use std::sync::atomic::{AtomicBool, Ordering};

static ENDS_WITH_ANSWER: AtomicBool = AtomicBool::new(false);

/// Record that this process drives its own agent and ends when that is done.
pub(crate) fn mark_standalone_process() {
    ENDS_WITH_ANSWER.store(true, Ordering::Release);
}

/// Whether this process drives its own agent, without the daemon.
pub(super) fn standalone_process() -> bool {
    ENDS_WITH_ANSWER.load(Ordering::Acquire)
}

/// What happens when a background task or plan ends.
pub(super) fn completion(notify: bool, wake: bool) -> &'static str {
    if wake {
        "You will be woken with the result when it ends."
    } else if standalone_process() {
        "You are not woken when it ends, and this process does not stay open for it: use `wait`, or its action=\"delivery\" with wake=true, if you need the result."
    } else if notify {
        "The user sees a notice when it ends, but you are not woken: use `wait`, or its action=\"delivery\" with wake=true."
    } else {
        "Notifications disabled. Use the `wait` tool to check status."
    }
}
