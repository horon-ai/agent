//! Lazily allocated per-session agent state that stays empty while a session is idle.
//!
//! Keeping cold turn, transport, skill, and tool-tracking fields behind a single
//! `Option<Box<AgentCold>>` keeps `Arc<tokio::sync::Mutex<Agent>>` inside the
//! tiny allocator size class (`<= 1008 B`) and avoids allocating empty `HashSet`
//! and `Option<String>` slots for idle sessions.

use super::{Agent, failover_budget};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct AgentCold {
    pub(super) active_skill: Option<String>,
    pub(super) last_upstream_provider: Option<String>,
    pub(super) last_connection_type: Option<String>,
    pub(super) last_status_detail: Option<String>,
    pub(super) last_serving_model: Option<String>,
    pub(super) current_turn_system_reminder: Option<String>,
    pub(super) turn_effort_override: Option<String>,
    pub(super) last_guardrail_notice: Option<String>,
    pub(super) model_before_preset: Option<(String, Option<String>)>,
    pub(super) idle_compaction_refused_fingerprint: Option<(u64, u64, Option<usize>)>,
    pub(super) pending_alerts: Vec<String>,
    pub(super) prompt_skills_snapshot: Vec<crate::prompt::SkillInfo>,
    pub(super) tool_call_ids: HashSet<String>,
    pub(super) tool_result_ids: HashSet<String>,
    pub(super) announced_mcp_tools: HashSet<String>,
    pub(super) announced_skills: HashSet<String>,
    pub(super) failover_budget: Option<failover_budget::FailoverBudgetState>,
}

impl Agent {
    #[inline]
    pub(super) fn cold(&self) -> Option<&AgentCold> {
        self.cold.as_deref()
    }

    #[inline]
    pub(super) fn cold_mut(&mut self) -> &mut AgentCold {
        self.cold.get_or_insert_with(|| Box::new(AgentCold::default()))
    }

    pub(super) fn merge_current_turn_reminder(&mut self, reminder: &str) {
        if reminder.trim().is_empty() {
            return;
        }
        Self::merge_system_reminder(&mut self.cold_mut().current_turn_system_reminder, reminder);
    }

    pub(super) fn clear_current_turn_reminder(&mut self) {
        if let Some(cold) = self.cold.as_deref_mut() {
            cold.current_turn_system_reminder = None;
        }
    }

    pub(super) fn set_last_status_detail(&mut self, detail: Option<String>) {
        match detail {
            Some(detail) => self.cold_mut().last_status_detail = Some(detail),
            None => {
                if let Some(cold) = self.cold.as_deref_mut() {
                    cold.last_status_detail = None;
                }
            }
        }
    }

    pub(super) fn set_last_guardrail_notice(&mut self, notice: Option<String>) {
        match notice {
            Some(notice) => self.cold_mut().last_guardrail_notice = Some(notice),
            None => {
                if let Some(cold) = self.cold.as_deref_mut() {
                    cold.last_guardrail_notice = None;
                }
            }
        }
    }

    pub(super) fn set_turn_effort_override(&mut self, effort: Option<String>) {
        match effort {
            Some(effort) => self.cold_mut().turn_effort_override = Some(effort),
            None => {
                if let Some(cold) = self.cold.as_deref_mut() {
                    cold.turn_effort_override = None;
                }
            }
        }
    }

    pub(super) fn set_active_skill(&mut self, skill: Option<String>) {
        match skill {
            Some(skill) => self.cold_mut().active_skill = Some(skill),
            None => {
                if let Some(cold) = self.cold.as_deref_mut() {
                    cold.active_skill = None;
                }
            }
        }
    }
}
