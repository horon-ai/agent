//! Process-local store of degradation receipts, one entry per session.
//!
//! A provider builds a request, notices while doing so that the catalog it is
//! about to send is narrower than the catalog it was given, and leaves the
//! receipts here. The turn loop takes them when it stores the assistant message
//! for that request, so the loss is recorded on the record that carried the
//! turn rather than in a log line nothing reads.
//!
//! Two properties matter and neither is a cache:
//!
//! * **Once per session.** A schema that drops `uniqueItems` drops it on every
//!   request for the whole session. Reporting it each turn would bury the one
//!   fact worth knowing under a per-request repeat, so the first sighting is the
//!   only one retained.
//! * **Never blocking.** Recording is a mutex-protected insert with no I/O, every
//!   lock acquisition tolerates poisoning, and the pending list is bounded. A
//!   failure here can at worst lose a receipt, never the request carrying it.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard};

use horon_agent_message_types::degradation::{DegradationKind, DegradationReceipt};

/// Receipts kept per session before further sightings are dropped.
///
/// A session reports a handful of distinct degradations; the cap exists so a
/// pathological catalog cannot grow this map without bound.
const PENDING_CAP: usize = 64;

/// Sessions tracked at once. Reaching this means the cleanup path did not run,
/// so the whole map is cleared rather than grown: every entry is process-local
/// bookkeeping that a later turn can re-report.
const SESSION_CAP: usize = 1_024;

/// What one session has seen and not yet reported.
#[derive(Debug, Default)]
struct SessionReceipts {
    seen: HashSet<(DegradationKind, String, String)>,
    pending: Vec<DegradationReceipt>,
}

static RECEIPTS: LazyLock<Mutex<HashMap<String, SessionReceipts>>> = LazyLock::new(Mutex::default);

/// Acquire `mutex`, recovering the guard from a poisoned lock.
///
/// A panic while the lock was held leaves the map unchanged in every path here,
/// so the poisoned state carries no corruption and the next caller may proceed.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Leave `receipts` for `session_id`, keeping only the ones this session has not
/// already seen.
///
/// Repeating a sighting is free: it is neither retained nor queued a second
/// time. Callers pass the receipts of one request, so the common case is a
/// request that degraded nothing and therefore records nothing at all.
pub fn record(session_id: &str, receipts: &[DegradationReceipt]) {
    if receipts.is_empty() {
        return;
    }
    let mut map = lock(&RECEIPTS);
    if map.len() >= SESSION_CAP && !map.contains_key(session_id) {
        map.clear();
    }
    let entry = map.entry(session_id.to_string()).or_default();
    for receipt in receipts {
        let key = (receipt.kind, receipt.tool.clone(), receipt.target.clone());
        if !entry.seen.insert(key) {
            continue;
        }
        if entry.pending.len() >= PENDING_CAP {
            // Leave it unseen so a later turn can still report it once room
            // frees up; reporting a subset is better than an unbounded queue.
            entry
                .seen
                .remove(&(receipt.kind, receipt.tool.clone(), receipt.target.clone()));
            continue;
        }
        entry.pending.push(receipt.clone());
    }
}

/// Take every receipt queued for `session_id`, leaving the seen set behind so a
/// repeat of the same degradation does not get reported twice.
pub fn take_pending(session_id: &str) -> Vec<DegradationReceipt> {
    let mut map = lock(&RECEIPTS);
    let Some(entry) = map.get_mut(session_id) else {
        return Vec::new();
    };
    let pending = std::mem::take(&mut entry.pending);
    if entry.seen.is_empty() {
        map.remove(session_id);
    }
    pending
}

/// Drop everything recorded for `session_id`, for a session that ended or was
/// torn down before its turns stored a message.
pub fn forget_session(session_id: &str) {
    lock(&RECEIPTS).remove(session_id);
}
