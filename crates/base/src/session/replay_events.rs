//! Recorders for the replay events a session keeps beside its messages.

use super::*;

impl Session {
    pub fn record_swarm_status_event(&mut self, members: Vec<crate::protocol::SwarmMemberStatus>) {
        let kind = StoredReplayEventKind::SwarmStatus { members };
        if self.replay_events.last().is_some_and(|last| last.kind == kind) {
            return;
        }
        let event = StoredReplayEvent {
            timestamp: Timestamp::now(),
            kind,
        };
        if let Some(cache) = self.event_state.memory_profile_cache.as_deref_mut() {
            cache.replay_events_count += 1;
            cache.replay_events_json_bytes += estimate_json_bytes(&event);
        }
        self.replay_events.push(event);
        self.mark_replay_events_append_dirty();
    }

    pub fn record_swarm_plan_event(
        &mut self,
        swarm_id: String,
        version: u64,
        items: Vec<crate::plan::PlanItem>,
        participants: Vec<String>,
        reason: Option<String>,
    ) {
        let kind = StoredReplayEventKind::SwarmPlan {
            swarm_id,
            version,
            items,
            participants,
            reason,
        };
        if self.replay_events.last().is_some_and(|last| last.kind == kind) {
            return;
        }
        let event = StoredReplayEvent {
            timestamp: Timestamp::now(),
            kind,
        };
        if let Some(cache) = self.event_state.memory_profile_cache.as_deref_mut() {
            cache.replay_events_count += 1;
            cache.replay_events_json_bytes += estimate_json_bytes(&event);
        }
        self.replay_events.push(event);
        self.mark_replay_events_append_dirty();
    }

    pub fn record_plan_mode_event(&mut self, mode: impl Into<String>) {
        let kind = StoredReplayEventKind::PlanMode { mode: mode.into() };
        if self.replay_events.last().is_some_and(|last| last.kind == kind) {
            return;
        }
        let event = StoredReplayEvent {
            timestamp: Timestamp::now(),
            kind,
        };
        if let Some(cache) = self.event_state.memory_profile_cache.as_deref_mut() {
            cache.replay_events_count += 1;
            cache.replay_events_json_bytes += estimate_json_bytes(&event);
        }
        self.replay_events.push(event);
        self.mark_replay_events_append_dirty();
    }
}
