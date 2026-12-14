//! Per-session consecutive unattended auto-turn hop tracking.
//!
//! Guards both `subagents` late-turn drains and `swarm` / external idle-wake
//! turns against runaway agent-to-agent ping-pong loops. Any real user turn
//! resets the session's consecutive counter to zero.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex as StdMutex, MutexGuard};

#[derive(Default)]
struct HopState {
    /// Consecutive unattended IRC-triggered turns since the last human turn.
    consecutive: HashMap<String, u32>,
    /// Active hop level while an IRC-triggered wake turn is running.
    active: HashMap<String, u32>,
}

static STATE: LazyLock<StdMutex<HopState>> = LazyLock::new(|| StdMutex::new(HopState::default()));

fn lock() -> MutexGuard<'static, HopState> {
    match STATE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// RAII guard that keeps `active[session_id]` set for the duration of an
/// unattended IRC wake turn and clears it on drop.
pub(crate) struct AutoTurnHopGuard {
    session_id: String,
    hop: u32,
}

impl AutoTurnHopGuard {
    pub(crate) fn hop(&self) -> u32 {
        self.hop
    }
}

impl Drop for AutoTurnHopGuard {
    fn drop(&mut self) {
        let mut state = lock();
        if state.active.get(&self.session_id).copied() == Some(self.hop) {
            state.active.remove(&self.session_id);
        }
    }
}

/// Attempt to start an unattended IRC wake turn for `session_id`.
///
/// Returns `None` if `max_auto_turns > 0` and the next hop would exceed it,
/// breaking infinite agent-to-agent wake loops cleanly.
pub(crate) fn try_begin_auto_turn(
    session_id: &str,
    incoming_hop: u32,
    max_auto_turns: u32,
) -> Option<AutoTurnHopGuard> {
    let mut state = lock();
    let prev = state.consecutive.get(session_id).copied().unwrap_or(0);
    let next_hop = incoming_hop.saturating_add(1).max(prev.saturating_add(1));
    if max_auto_turns > 0 && next_hop > max_auto_turns {
        return None;
    }
    state.consecutive.insert(session_id.to_string(), next_hop);
    state.active.insert(session_id.to_string(), next_hop);
    Some(AutoTurnHopGuard {
        session_id: session_id.to_string(),
        hop: next_hop,
    })
}

/// Current active auto-turn hop for `session_id` (0 during human-initiated turns).
pub(crate) fn current_hop(session_id: &str) -> u32 {
    lock().active.get(session_id).copied().unwrap_or(0)
}

/// Consecutive unattended auto-turns observed for `session_id` since the last human input.
pub(crate) fn consecutive_count(session_id: &str) -> u32 {
    lock().consecutive.get(session_id).copied().unwrap_or(0)
}

/// Reset the unattended loop counter when a real user turn arrives.
pub(crate) fn note_user_turn(session_id: &str) {
    let mut state = lock();
    state.consecutive.remove(session_id);
}

/// Clear every hop entry owned by a removed session.
pub(crate) fn forget(session_id: &str) {
    let mut state = lock();
    state.consecutive.remove(session_id);
    state.active.remove(session_id);
}

#[cfg(test)]
pub(crate) fn clear_for_tests() {
    let mut state = lock();
    state.consecutive.clear();
    state.active.clear();
}
