use crate::i18n::in_language;
use horon_agent_time::{Duration as TimeDelta, Timestamp};
use horon_agent_tool_types::Language;
use serde::{Deserialize, Serialize};

pub(crate) mod budget;
mod due;
mod manager;
mod paths;
mod persistence;
mod prompt;
pub(crate) mod resume;
pub mod runner;
pub mod scheduler;

#[cfg(test)]
#[path = "ambient/runner_resume_tests.rs"]
mod resume_tests;
pub use manager::AmbientManager;
pub use persistence::{AmbientLock, BlockedApproval, BlockedApprovalStore, ScheduledQueue, with_records_lock};
pub(crate) use prompt::scheduled_notice;
pub use prompt::{
    CycleScope, MemoryGraphHealth, RecentSessionInfo, ResourceBudget, build_ambient_system_prompt,
    format_minutes_human, format_scheduled_session_message, gather_feedback_memories, gather_memory_graph_health,
    gather_recent_sessions,
};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Ambient mode status
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum AmbientStatus {
    #[default]
    Idle,
    Running {
        detail: String,
    },
    Scheduled {
        next_wake: Timestamp,
    },
    Paused {
        reason: String,
    },
    Disabled,
}

/// Priority for scheduled items
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Low,
    Normal,
    High,
}

/// Where a scheduled task should be delivered when it becomes due.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleTarget {
    /// Wake the ambient agent and hand it the queued task.
    #[default]
    Ambient,
    /// Deliver the reminder back into a specific interactive session.
    Session { session_id: String },
    /// Spawn a single new session derived from the originating session.
    Spawn { parent_session_id: String },
}

impl ScheduleTarget {
    pub fn is_direct_delivery(&self) -> bool {
        matches!(self, Self::Session { .. } | Self::Spawn { .. })
    }
}

/// How a task comes back after it was delivered.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Repeat {
    pub every_secs: i64,
    /// The last moment it may be due, so a loop that was forgotten ends.
    pub until: Timestamp,
    /// How often it is delivered from here on; no limit without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_left: Option<u32>,
}

impl Repeat {
    /// A turn costs money, and a shorter interval leaves no time for one.
    pub const SHORTEST: TimeDelta = TimeDelta::minutes(1);
    pub const LIFETIME: TimeDelta = TimeDelta::days(7);

    pub fn new(every: TimeDelta, now: Timestamp, runs: Option<u32>) -> Self {
        Self {
            every_secs: every.whole_seconds(),
            until: now + Self::LIFETIME,
            runs_left: runs,
        }
    }

    /// `every 10m, 5 to go`.
    pub fn describe(&self) -> String {
        self.describe_in(Language::En)
    }

    pub(crate) fn describe_in(&self, lang: Language) -> String {
        let every = prompt::format_duration_rough(TimeDelta::seconds(self.every_secs));
        match self.runs_left {
            Some(runs) => in_language!(
                lang,
                "every {every}, {runs} to go",
                "{every}마다, {runs}번 남음",
                "{every}ごと、残り {runs} 回",
                "每 {every}，还剩 {runs} 次",
                "cada {every}, quedan {runs}",
            ),
            None => in_language!(
                lang,
                "every {every}",
                "{every}마다",
                "{every}ごと",
                "每 {every}",
                "cada {every}"
            ),
        }
    }
}

impl ScheduledItem {
    /// The task as it is due next, when it repeats and is delivered `now`.
    ///
    /// The interval counts from now, not from when it was due: a daemon that was
    /// away delivers it once and does not catch up.
    pub(crate) fn after_delivery(&self, now: Timestamp) -> Option<Self> {
        let repeat = self.repeat.as_ref()?;
        let runs_left = match repeat.runs_left {
            Some(runs) => Some(runs.checked_sub(1).filter(|runs| *runs > 0)?),
            None => None,
        };
        let scheduled_for = now + TimeDelta::seconds(repeat.every_secs);
        (scheduled_for <= repeat.until).then(|| Self {
            scheduled_for,
            repeat: Some(Repeat {
                runs_left,
                ..repeat.clone()
            }),
            ..self.clone()
        })
    }
}

/// A scheduled ambient task
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledItem {
    pub id: String,
    pub scheduled_for: Timestamp,
    pub context: String,
    pub priority: Priority,
    #[serde(default)]
    pub target: ScheduleTarget,
    pub created_by_session: String,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relevant_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
}

/// Persistent ambient state
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AmbientState {
    pub status: AmbientStatus,
    pub last_run: Option<Timestamp>,
    pub last_summary: Option<String>,
    pub last_compactions: Option<u32>,
    pub last_memories_modified: Option<u32>,
    pub total_cycles: u64,
}

/// Result from an ambient cycle
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmbientCycleResult {
    pub summary: String,
    pub memories_modified: u32,
    pub compactions: u32,
    pub proactive_work: Option<String>,
    pub next_schedule: Option<ScheduleRequest>,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    pub status: CycleStatus,
    /// Full conversation transcript (markdown) for cycle notifications
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CycleStatus {
    Complete,
    Interrupted,
    Incomplete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRequest {
    pub wake_in_minutes: Option<u32>,
    pub wake_at: Option<Timestamp>,
    pub context: String,
    pub priority: Priority,
    #[serde(default)]
    pub target: ScheduleTarget,
    #[serde(default)]
    pub created_by_session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relevant_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
