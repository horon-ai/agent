use crate::bus::{BackgroundTaskProgress, BackgroundTaskProgressEvent, BackgroundTaskStatus};
use anyhow::Result;
use horon_agent_time::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Directory for background task output files.
///
/// One per user: the temporary directory is shared by every user of the
/// machine, and a task's output and command line belong to its owner alone.
pub fn task_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "horon-agent-bg-tasks-{}",
        horon_agent_platform::paths::user_discriminator()
    ))
}

/// Make sure `dir` exists, belongs to this user and is closed to everyone else.
///
/// A task whose files cannot be written would run unseen or not at all, so
/// nothing starts when this fails.
pub(super) fn prepare_task_dir(dir: &Path) -> Result<()> {
    horon_agent_platform::create_private_dir(dir, true)
        .and_then(|()| std::fs::symlink_metadata(dir))
        .and_then(|metadata| horon_agent_platform::fs::verify_private_dir_metadata(&metadata))
        .map_err(|error| {
            anyhow::anyhow!(
                "Background tasks need a private directory, and {} is not usable: {error}",
                dir.display()
            )
        })?;
    horon_agent_platform::fs::harden_dir_permissions(dir);
    Ok(())
}

pub(super) const EXIT_MARKER_PREFIX: &str = "--- Command finished with exit code: ";
const MAX_EVENT_HISTORY: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskEventKind {
    Progress,
    Checkpoint,
    Completed,
    Failed,
    Superseded,
    Cancelled,
    DeliveryUpdated,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackgroundTaskEventRecord {
    pub kind: BackgroundTaskEventKind,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<BackgroundTaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<BackgroundTaskProgress>,
}

/// Status file format (written to disk)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskStatusFile {
    pub task_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub session_id: String,
    pub status: BackgroundTaskStatus,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub pid: Option<u32>,
    /// PID of the process whose in-process future owns (or owned) this task.
    /// `None` for files written by older builds. Used to reconcile phantom
    /// `Running` entries after the owning server crashes or exec-reloads;
    /// files without owner metadata are deliberately never reconciled, so a
    /// task genuinely running in another live process cannot be clobbered.
    #[serde(default)]
    pub owner_pid: Option<u32>,
    /// Per-process random instance token of the owning process. Exec-based
    /// server reloads keep the PID, so PID alone cannot distinguish "this
    /// process, task still bootstrapping" from "same PID after exec, task
    /// future is gone". A fresh token per process image resolves that.
    #[serde(default)]
    pub owner_instance: Option<String>,
    #[serde(default)]
    pub detached: bool,
    #[serde(default = "default_true")]
    pub notify: bool,
    #[serde(default)]
    pub wake: bool,
    #[serde(default)]
    pub progress: Option<BackgroundTaskProgress>,
    #[serde(default)]
    pub event_history: Vec<BackgroundTaskEventRecord>,
    /// Stall watchdog window in seconds, when armed: the agent is woken after
    /// this long with no new output bytes and no progress events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_wake_seconds: Option<u64>,
    /// Tool call that started this task, when the caller supplied one. Files
    /// written before this field existed deserialize with `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Shell command line the task runs, when known, so a client can show it
    /// without re-reading the tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Working directory the task runs in, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// The error every cancellation path writes into a task's status file.
pub(super) const CANCELLED_BY_USER: &str = "Cancelled by user";

impl TaskStatusFile {
    /// The word a status line shows. A cancelled task is stored as failed, and
    /// reading "failed" would send a model looking for a fault.
    pub fn label(&self) -> &'static str {
        match self.status {
            BackgroundTaskStatus::Running => "running",
            BackgroundTaskStatus::Completed => "completed",
            BackgroundTaskStatus::Superseded => "superseded",
            BackgroundTaskStatus::Failed if self.error.as_deref() == Some(CANCELLED_BY_USER) => "cancelled",
            BackgroundTaskStatus::Failed => "failed",
        }
    }
}

fn default_true() -> bool {
    true
}

/// Random per-process-image instance token for `owner_instance`. Generated
/// once per process image (exec-based reloads get a fresh token even though
/// the PID is unchanged), so status files can tell "this process, task still
/// alive" apart from "same PID after exec, task future is gone".
pub fn process_instance_token() -> &'static str {
    use std::sync::OnceLock;
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
}

pub(super) fn normalize_delivery(notify: bool, wake: bool) -> (bool, bool) {
    (notify || wake, wake)
}

pub(super) fn push_task_event(status: &mut TaskStatusFile, event: BackgroundTaskEventRecord) {
    status.event_history.push(event);
    let overflow = status.event_history.len().saturating_sub(MAX_EVENT_HISTORY);
    if overflow > 0 {
        status.event_history.drain(0..overflow);
    }
}

pub(super) fn progress_event_record(
    kind: BackgroundTaskEventKind,
    progress: BackgroundTaskProgress,
) -> BackgroundTaskEventRecord {
    BackgroundTaskEventRecord {
        kind,
        timestamp: Timestamp::now().to_rfc3339(),
        message: progress.message.clone(),
        status: Some(BackgroundTaskStatus::Running),
        exit_code: None,
        progress: Some(progress),
    }
}

fn terminal_event_kind(status: &BackgroundTaskStatus, error: Option<&str>) -> BackgroundTaskEventKind {
    match status {
        BackgroundTaskStatus::Completed => BackgroundTaskEventKind::Completed,
        BackgroundTaskStatus::Superseded => BackgroundTaskEventKind::Superseded,
        BackgroundTaskStatus::Failed if error == Some(CANCELLED_BY_USER) => BackgroundTaskEventKind::Cancelled,
        BackgroundTaskStatus::Failed => BackgroundTaskEventKind::Failed,
        BackgroundTaskStatus::Running => BackgroundTaskEventKind::Progress,
    }
}

pub(super) fn terminal_event_record(
    status: BackgroundTaskStatus,
    exit_code: Option<i32>,
    error: Option<&str>,
) -> BackgroundTaskEventRecord {
    BackgroundTaskEventRecord {
        kind: terminal_event_kind(&status, error),
        timestamp: Timestamp::now().to_rfc3339(),
        message: error.map(ToString::to_string),
        status: Some(status),
        exit_code,
        progress: None,
    }
}

pub(super) fn progress_wait_reason(event: Option<&BackgroundTaskEventRecord>) -> BackgroundTaskWaitReason {
    match event.map(|event| &event.kind) {
        Some(BackgroundTaskEventKind::Checkpoint) => BackgroundTaskWaitReason::Checkpoint,
        _ => BackgroundTaskWaitReason::Progress,
    }
}

// Progress-display formatting now lives in `horon-agent-background-types` (pure
// functions over BackgroundTaskProgress); re-export for existing callers.
pub use horon_agent_background_types::{format_progress_display, format_progress_summary, render_progress_bar};

pub(super) fn progress_equivalent(a: &BackgroundTaskProgress, b: &BackgroundTaskProgress) -> bool {
    a.kind == b.kind
        && a.percent == b.percent
        && a.message == b.message
        && a.current == b.current
        && a.total == b.total
        && a.unit == b.unit
        && a.eta_seconds == b.eta_seconds
        && a.source == b.source
}

#[derive(Debug, Clone, Default)]
pub struct RunningBackgroundProgress {
    pub task_id: String,
    pub tool_name: String,
    pub label: String,
    pub detail: Option<String>,
}

/// Information returned when a background task is started
#[derive(Debug, Clone, Serialize)]
pub struct BackgroundTaskInfo {
    pub task_id: String,
    pub output_file: PathBuf,
    pub status_file: PathBuf,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskWaitReason {
    AlreadyFinished,
    Finished,
    Progress,
    Checkpoint,
    /// The task's stall watchdog fired while this wait was blocked.
    Stalled,
    Timeout,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackgroundTaskWaitResult {
    pub reason: BackgroundTaskWaitReason,
    pub task: TaskStatusFile,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_event: Option<BackgroundTaskProgressEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_record: Option<BackgroundTaskEventRecord>,
}

/// Total byte budget for background task artifacts under the task directory.
pub const ARTIFACT_BYTE_BUDGET: u64 = 256 * 1024 * 1024;

/// File-count budget for background task artifacts under the task directory.
pub const ARTIFACT_FILE_BUDGET: usize = 4096;

/// The most recent terminal tasks whose artifacts are never reclaimed by the
/// budget sweep, so the two latest results stay inspectable after a burst of
/// short tasks.
pub const RETAIN_RECENT_TERMINAL: usize = 2;

/// Environment variable selecting the artifact retention policy.
pub const ARTIFACT_RETENTION_ENV: &str = "HORON_AGENT_JOBS_ARTIFACT_RETENTION";

/// What the manager does when the artifact budget is exhausted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactRetentionPolicy {
    /// Never reclaim; refuse to start a new background task while full.
    Preserve,
    /// Reclaim the oldest terminal artifacts; keep starting new tasks.
    #[default]
    Rotate,
}

impl ArtifactRetentionPolicy {
    /// Read the policy from [`ARTIFACT_RETENTION_ENV`], defaulting to rotate.
    /// An unrecognized value is treated as the default rather than failing a
    /// daemon start.
    pub fn from_env() -> Self {
        match std::env::var(ARTIFACT_RETENTION_ENV) {
            Ok(raw) => Self::parse(&raw).unwrap_or(Self::Rotate),
            Err(_) => Self::Rotate,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "preserve" => Some(Self::Preserve),
            "rotate" => Some(Self::Rotate),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preserve => "preserve",
            Self::Rotate => "rotate",
        }
    }
}

/// Budgets the artifact sweep enforces. Injectable so tests can use a budget
/// small enough to exercise eviction with a handful of files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactRetention {
    pub byte_budget: u64,
    pub file_budget: usize,
    pub retain_recent_terminal: usize,
}

impl ArtifactRetention {
    pub fn is_full(self, bytes: u64, files: usize) -> bool {
        bytes > self.byte_budget || files > self.file_budget
    }
}

impl Default for ArtifactRetention {
    fn default() -> Self {
        Self {
            byte_budget: ARTIFACT_BYTE_BUDGET,
            file_budget: ARTIFACT_FILE_BUDGET,
            retain_recent_terminal: RETAIN_RECENT_TERMINAL,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BackgroundCleanupResult {
    pub matched_files: usize,
    pub removed_files: usize,
    pub skipped_running_files: usize,
    /// Retention policy in force when the sweep ran.
    pub policy: ArtifactRetentionPolicy,
    /// Bytes actually freed by this sweep.
    pub reclaimed_bytes: u64,
    /// True when the protected set alone still exceeds the budget.
    pub over_budget: bool,
    /// Bytes still on disk after the sweep.
    pub remaining_bytes: u64,
    /// Files still on disk after the sweep.
    pub remaining_files: usize,
    /// Terminal tasks whose artifacts this sweep removed.
    pub removed_task_ids: Vec<String>,
}

/// Internal tracking for a running task
pub(super) struct RunningTask {
    pub(super) task_id: String,
    pub(super) tool_name: String,
    pub(super) display_name: Option<String>,
    pub(super) session_id: String,
    pub(super) status_path: PathBuf,
    pub(super) started_at: Instant,
    pub(super) started_at_rfc3339: String,
    pub(super) delivery_flags: watch::Sender<(bool, bool)>,
    pub(super) handle: JoinHandle<Result<TaskResult>>,
}

/// Result from a background task execution
pub struct TaskResult {
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub status: Option<BackgroundTaskStatus>,
}

impl TaskResult {
    pub fn completed(exit_code: Option<i32>) -> Self {
        Self {
            exit_code,
            error: None,
            status: Some(BackgroundTaskStatus::Completed),
        }
    }

    pub fn failed(exit_code: Option<i32>, error: impl Into<String>) -> Self {
        Self {
            exit_code,
            error: Some(error.into()),
            status: Some(BackgroundTaskStatus::Failed),
        }
    }

    pub fn superseded(exit_code: Option<i32>, detail: impl Into<String>) -> Self {
        Self {
            exit_code,
            error: Some(detail.into()),
            status: Some(BackgroundTaskStatus::Superseded),
        }
    }
}
