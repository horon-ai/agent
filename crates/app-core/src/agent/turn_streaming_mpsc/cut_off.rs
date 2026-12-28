//! What the transcript says of work that ended with its turn.
//!
//! A reload and a cancellation stop a turn through the same signal. The texts
//! must differ, because a session whose last row names a reload is continued
//! after the next start, and a user who pressed stop does not want that.

use crate::server::reload_requested;

/// What ends an answer the model was still writing.
pub(super) fn answer_note() -> &'static str {
    if reload_requested() {
        "\n\n[generation interrupted - server reloading]"
    } else {
        "\n\n[generation interrupted - cancelled]"
    }
}

/// The result of a call that never ran.
pub(super) fn skipped_call() -> &'static str {
    if reload_requested() {
        "[Skipped - server reloading]"
    } else {
        "[Skipped - the turn was cancelled]"
    }
}

/// The error a client is told for either kind of call.
pub(super) fn error() -> &'static str {
    if reload_requested() {
        "interrupted by reload"
    } else {
        "cancelled"
    }
}

/// What stopped a call that was running.
pub(super) fn cause() -> &'static str {
    if reload_requested() {
        "interrupted by server reload"
    } else {
        "cancelled with the turn"
    }
}
