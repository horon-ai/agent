//! What a tool result may promise about a wake-up or a notice.
//!
//! The daemon's bus loop wakes an agent and shows notices when background work
//! ends (`server/background_tasks.rs`). `horon run` and `horon repl` drive the
//! agent in a process without that loop, so nothing arrives there unasked and
//! the result has to say so, or the model ends its turn waiting for a wake-up.

use std::sync::atomic::{AtomicBool, Ordering};

static UNATTENDED_BY_DAEMON: AtomicBool = AtomicBool::new(false);

/// Record that this process runs turns without the daemon's delivery loop.
pub fn mark_process_without_delivery() {
    UNATTENDED_BY_DAEMON.store(true, Ordering::Release);
}

/// Whether wake-ups and notices reach a session of this process.
pub(crate) fn delivered() -> bool {
    !UNATTENDED_BY_DAEMON.load(Ordering::Acquire)
}

/// What happens when a background task or plan ends.
pub(super) fn completion(notify: bool, wake: bool) -> &'static str {
    if !delivered() {
        "Nothing announces its end in this process: use `wait` with action=\"wait\" before you finish your answer."
    } else if wake {
        "You will be woken with the result when it ends."
    } else if notify {
        "The user sees a notice when it ends, but you are not woken: use `wait`, or its action=\"delivery\" with wake=true."
    } else {
        "Notifications disabled. Use the `wait` tool to check status."
    }
}

/// What an armed stall watchdog does after `seconds` without activity.
pub(super) fn stall(seconds: u64) -> String {
    let effect = if delivered() {
        "you will be woken"
    } else {
        "a `wait` on the task returns"
    };
    format!("Stall watchdog armed: {effect} after {seconds}s with no output or progress (resets on activity).\n")
}
