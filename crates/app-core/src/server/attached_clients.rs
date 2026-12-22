//! Which sessions a client is looking at right now.
//!
//! When a model fails, a session that somebody looks at asks before it goes on
//! with another one, and an unattended session goes on by itself.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// Sessions with at least one live client, mapped to the connections that show
/// them.
///
/// A set per session rather than a bare set of session ids: detaching one of two
/// windows must not report the session as clientless while the other is still
/// attached.
static ATTACHED: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Mutex::default);

fn attached() -> MutexGuard<'static, HashMap<String, HashSet<String>>> {
    ATTACHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a live client is attached to `session_id` right now.
///
/// `false` is exactly what permits an unattended switch, so it must not be read
/// as "no client will ever connect": one may attach later and then needs the
/// event emitted meanwhile.
pub(crate) fn session_has_attached_client(session_id: &str) -> bool {
    attached().contains_key(session_id)
}

/// Record that `connection_id` shows `session_id`, and no other session from now
/// on: a connection follows one session, which `/clear` and a resume replace.
pub(super) fn mark_client_attached(session_id: &str, connection_id: &str) {
    let mut sessions = attached();
    sessions.retain(|_, connections| {
        connections.remove(connection_id);
        !connections.is_empty()
    });
    sessions
        .entry(session_id.to_string())
        .or_default()
        .insert(connection_id.to_string());
}

pub(super) fn mark_client_detached(session_id: &str, connection_id: &str) {
    let mut sessions = attached();
    if let Some(connections) = sessions.get_mut(session_id) {
        connections.remove(connection_id);
        if connections.is_empty() {
            sessions.remove(session_id);
        }
    }
}
