//! Background task management tool
//!
//! Allows the agent to list, wait on, inspect, read output from, and manage
//! background tasks.

use super::{Tool, ToolContext, ToolOutput};
use crate::background;
use crate::bus::BackgroundTaskStatus;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

fn default_watch_notify() -> bool {
    true
}

fn default_watch_wake() -> bool {
    true
}

fn default_wait_return_on_progress() -> bool {
    true
}

const DEFAULT_WAIT_SECONDS: u64 = 60;
const MAX_WAIT_SECONDS: u64 = 60 * 60;
const DEFAULT_TAIL_LINES: usize = 80;
const DEFAULT_WAIT_PREVIEW_LINES: usize = 40;
const MAX_OUTPUT_BYTES: usize = 50_000;

#[path = "bg_wait.rs"]
mod bg_wait;

pub struct BgTool;

impl BgTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct BgInput {
    /// Action to perform: list, status, output, tail, cancel, cleanup, watch, delivery, subscribe, wait
    #[serde(default)]
    action: Option<String>,
    /// Short display label describing why this tool call is being made.
    #[serde(default)]
    intent: Option<String>,
    /// Task ID (for single-task actions)
    #[serde(default)]
    task_id: Option<String>,
    /// Task IDs (for multi-task wait/status/output where supported)
    #[serde(default)]
    task_ids: Option<Vec<String>>,
    /// Use the latest matching task when task_id is omitted
    #[serde(default)]
    latest: Option<bool>,
    /// Restrict implicit selection/listing to this session. Defaults to false for list and true for implicit selection.
    #[serde(default)]
    session_only: Option<bool>,
    /// Status filter, either a string or array of strings: running/completed/failed/superseded/terminal/all
    #[serde(default)]
    status_filter: Option<Value>,
    /// Max age in hours for cleanup (default: 24)
    #[serde(default)]
    max_age_hours: Option<u64>,
    /// Dry-run cleanup without deleting files
    #[serde(default)]
    dry_run: Option<bool>,
    /// Whether to notify on completion when using watch/delivery (default: true)
    #[serde(default)]
    notify: Option<bool>,
    /// Whether to wake on completion when using watch/delivery (default: true)
    #[serde(default)]
    wake: Option<bool>,
    /// For watch/delivery: also arm a stall watchdog that wakes the agent after
    /// this many seconds with no new output or progress (resets on activity)
    #[serde(default)]
    stall_wake_seconds: Option<u64>,
    /// Max seconds to block when using wait (default: 60, capped at 3600)
    #[serde(default)]
    max_wait_seconds: Option<u64>,
    /// Whether wait should return on progress/checkpoint events (default: true)
    #[serde(default)]
    return_on_progress: Option<bool>,
    /// Multi-task wait mode: any, all, first_failure
    #[serde(default)]
    wait_mode: Option<String>,
    /// For wait: also treat child agents of this session as a source
    #[serde(default)]
    children: Option<bool>,
    /// For wait: also treat queued peer (IRC) messages as a source
    #[serde(default)]
    messages: Option<bool>,
    /// Tail only the last N lines for output/tail and wait previews
    #[serde(default)]
    tail_lines: Option<usize>,
    /// Alias for tail_lines
    #[serde(default)]
    lines: Option<usize>,
    /// Include an output preview when wait returns; failed tasks preview by default
    #[serde(default)]
    include_output_preview: Option<bool>,
    /// Optional grace period for detached cancellation before SIGKILL
    #[serde(default)]
    graceful_timeout_ms: Option<u64>,
}

fn infer_action_from_intent(intent: Option<&str>) -> Option<&'static str> {
    let intent = intent?.trim().to_ascii_lowercase();
    if intent.is_empty() {
        return None;
    }

    if intent.contains("wait") || intent.contains("await") {
        Some("wait")
    } else if intent.contains("retention") || intent.contains("budget") {
        Some("retention")
    } else if intent.contains("tail") {
        Some("tail")
    } else if intent.contains("output") || intent.contains("log") {
        Some("output")
    } else if intent.contains("status") || intent.contains("progress") || intent.contains("check") {
        Some("status")
    } else if intent.contains("cancel") || intent.contains("stop") {
        Some("cancel")
    } else if intent.contains("clean") {
        Some("cleanup")
    } else if intent.contains("list") || intent.contains("show") {
        Some("list")
    } else {
        None
    }
}

fn resolve_action(params: &BgInput) -> Result<String> {
    if let Some(action) = params
        .action
        .as_deref()
        .map(str::trim)
        .filter(|action| !action.is_empty())
    {
        return Ok(action.to_ascii_lowercase());
    }

    if let Some(action) = infer_action_from_intent(params.intent.as_deref()) {
        return Ok(action.to_string());
    }

    Err(anyhow::anyhow!(
        "Missing required wait action. Use one of: list, status, output, tail, cancel, cleanup, retention, delivery, subscribe, wait. For example: wait action=\"wait\"."
    ))
}

fn status_label(status: &BackgroundTaskStatus) -> &'static str {
    match status {
        BackgroundTaskStatus::Running => "running",
        BackgroundTaskStatus::Completed => "completed",
        BackgroundTaskStatus::Superseded => "superseded",
        BackgroundTaskStatus::Failed => "failed",
    }
}

fn is_terminal(status: &BackgroundTaskStatus) -> bool {
    !matches!(status, BackgroundTaskStatus::Running)
}

fn is_success(status: &BackgroundTaskStatus, exit_code: Option<i32>) -> Option<bool> {
    match status {
        BackgroundTaskStatus::Running => None,
        BackgroundTaskStatus::Completed => Some(exit_code.unwrap_or(0) == 0),
        BackgroundTaskStatus::Superseded => Some(true),
        BackgroundTaskStatus::Failed => Some(false),
    }
}

fn parse_status_filter(value: Option<&Value>) -> HashSet<&'static str> {
    let mut set = HashSet::new();
    let Some(value) = value else {
        return set;
    };

    let mut add = |raw: &str| match raw.to_ascii_lowercase().as_str() {
        "running" => {
            set.insert("running");
        }
        "completed" | "success" | "succeeded" => {
            set.insert("completed");
        }
        "failed" | "failure" | "error" => {
            set.insert("failed");
        }
        "superseded" => {
            set.insert("superseded");
        }
        "terminal" | "finished" | "done" => {
            set.insert("completed");
            set.insert("failed");
            set.insert("superseded");
        }
        "all" | "any" => {}
        _ => {}
    };

    match value {
        Value::String(s) => add(s),
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    add(s);
                }
            }
        }
        _ => {}
    }

    set
}

fn task_matches_filter(task: &background::TaskStatusFile, filter: &HashSet<&str>) -> bool {
    filter.is_empty() || filter.contains(status_label(&task.status))
}

fn task_metadata(manager: &background::BackgroundTaskManager, task: &background::TaskStatusFile) -> Value {
    json!({
        "task_id": task.task_id,
        "display_name": task.display_name,
        "tool_name": task.tool_name,
        "status": status_label(&task.status),
        "is_terminal": is_terminal(&task.status),
        "is_success": is_success(&task.status, task.exit_code),
        "exit_code": task.exit_code,
        "error": task.error,
        "session_id": task.session_id,
        "started_at": task.started_at,
        "completed_at": task.completed_at,
        "duration_secs": task.duration_secs,
        "notify": task.notify,
        "wake": task.wake,
        "pid": task.pid,
        "detached": task.detached,
        "progress": task.progress,
        "event_history": task.event_history,
        "output_file": manager.output_path_for(&task.task_id).to_string_lossy(),
        "status_file": manager.status_path_for(&task.task_id).to_string_lossy(),
    })
}

fn format_task_details(task: &background::TaskStatusFile) -> String {
    let mut output = format!(
        "Task: {}\n\
         Name: {}\n\
         Tool: {}\n\
         Status: {}\n\
         Session: {}\n\
         Started: {}\n",
        task.task_id,
        crate::message::background_task_display_label(&task.tool_name, task.display_name.as_deref()),
        task.tool_name,
        status_label(&task.status),
        task.session_id,
        task.started_at,
    );

    if let Some(completed) = task.completed_at.as_ref() {
        output.push_str(&format!("Completed: {}\n", completed));
    }
    if let Some(duration) = task.duration_secs {
        output.push_str(&format!("Duration: {:.2}s\n", duration));
    }
    if let Some(exit_code) = task.exit_code {
        output.push_str(&format!("Exit code: {}\n", exit_code));
    }
    if let Some(progress) = task.progress.as_ref() {
        output.push_str(&format!(
            "Progress: {}\n",
            crate::background::format_progress_display(progress, 18)
        ));
        output.push_str(&format!("Progress updated: {}\n", progress.updated_at));
    }
    output.push_str(&format!("Notify: {}\n", task.notify));
    output.push_str(&format!("Wake: {}\n", task.wake));
    if let Some(error) = task.error.as_ref() {
        output.push_str(&format!("Error: {}\n", error));
    }

    if !task.event_history.is_empty() {
        output.push_str("Recent events:\n");
        let start = task.event_history.len().saturating_sub(5);
        for event in &task.event_history[start..] {
            let message = event
                .message
                .as_deref()
                .filter(|message| !message.is_empty())
                .map(|message| format!(" · {}", crate::util::truncate_str(message, 80)))
                .unwrap_or_default();
            output.push_str(&format!("- {:?} · {}{}\n", event.kind, event.timestamp, message));
        }
    }

    output
}

fn tail_lines(output: &str, lines: usize) -> String {
    if lines == 0 {
        return String::new();
    }
    let collected: Vec<&str> = output.lines().rev().take(lines).collect();
    collected.into_iter().rev().collect::<Vec<_>>().join("\n")
}

fn output_preview(output: &str, tail: Option<usize>) -> (String, bool) {
    if let Some(lines) = tail {
        let tailed = tail_lines(output, lines);
        let truncated = tailed.len() < output.len();
        return (tailed, truncated);
    }

    if output.len() > MAX_OUTPUT_BYTES {
        (
            format!(
                "{}...\n\n(Output truncated. Use `read` tool on the output file for full content, or `wait action=\"tail\"` for recent lines.)",
                crate::util::truncate_str(output, MAX_OUTPUT_BYTES)
            ),
            true,
        )
    } else {
        (output.to_string(), false)
    }
}

fn format_retention_report(result: &background::BackgroundCleanupResult) -> String {
    let mut output = format!(
        "Background artifact retention ({}): removed {} file(s), reclaimed {} bytes.\nRemaining: {} bytes across {} file(s).\n",
        result.policy.as_str(),
        result.removed_files,
        result.reclaimed_bytes,
        result.remaining_bytes,
        result.remaining_files
    );
    if !result.removed_task_ids.is_empty() {
        output.push_str(&format!("Removed tasks: {}\n", result.removed_task_ids.join(", ")));
    }
    if result.over_budget {
        output.push_str(
            "Budget is still exceeded by the protected set (running, detached, recently finished, or waited-on tasks). Nothing protected was removed.\n",
        );
    }
    output
}

fn wait_reason_label(reason: background::BackgroundTaskWaitReason) -> &'static str {
    match reason {
        background::BackgroundTaskWaitReason::AlreadyFinished => "already_finished",
        background::BackgroundTaskWaitReason::Finished => "finished",
        background::BackgroundTaskWaitReason::Progress => "progress",
        background::BackgroundTaskWaitReason::Checkpoint => "checkpoint",
        background::BackgroundTaskWaitReason::Stalled => "stalled",
        background::BackgroundTaskWaitReason::Timeout => "timeout",
    }
}

async fn filtered_tasks(
    manager: &background::BackgroundTaskManager,
    ctx: &ToolContext,
    params: &BgInput,
    default_session_only: bool,
) -> Vec<background::TaskStatusFile> {
    let mut tasks = manager.list().await;
    let session_only = params.session_only.unwrap_or(default_session_only);
    let filter = parse_status_filter(params.status_filter.as_ref());
    tasks.retain(|task| {
        ((!session_only && task.tool_name != "task") || task.session_id == ctx.session_id)
            && task_matches_filter(task, &filter)
    });
    tasks
}

/// Resolve a `task_id` argument, which may also be a service name.
///
/// A named `bash` service is addressed by the name the call gave it. A real
/// task id always wins over a display name, a live running task wins over a
/// stale status file left by an earlier run, and an unknown reference is passed
/// through unchanged so the existing "task not found" error still names it.
async fn resolve_task_reference(
    manager: &background::BackgroundTaskManager,
    ctx: &ToolContext,
    reference: &str,
) -> Result<String> {
    let tasks = manager.list().await;
    if let Some(task) = tasks.iter().find(|task| task.task_id == reference) {
        anyhow::ensure!(
            task.tool_name != "task" || task.session_id == ctx.session_id,
            "Task not found: {reference}"
        );
        return Ok(reference.to_string());
    }
    let named: Vec<&background::TaskStatusFile> = tasks
        .iter()
        .filter(|task| task.session_id == ctx.session_id && task.display_name.as_deref() == Some(reference))
        .collect();
    if let Some(task) = named
        .iter()
        .find(|task| task.status == BackgroundTaskStatus::Running && manager.task_owner_is_live(task))
    {
        return Ok(task.task_id.clone());
    }
    if let Some(task) = named.iter().find(|task| task.status == BackgroundTaskStatus::Running) {
        return Ok(task.task_id.clone());
    }
    Ok(named
        .first()
        .map(|task| task.task_id.clone())
        .unwrap_or_else(|| reference.to_string()))
}

async fn resolve_task_ids(
    manager: &background::BackgroundTaskManager,
    ctx: &ToolContext,
    params: &BgInput,
    action: &str,
    allow_multiple: bool,
) -> Result<Vec<String>> {
    let task_ids = params.task_ids.as_deref().unwrap_or(&[]);
    if !task_ids.is_empty() {
        if !allow_multiple && task_ids.len() > 1 {
            return Err(anyhow::anyhow!(
                "action '{}' accepts only one task_id; got {} task_ids",
                action,
                task_ids.len()
            ));
        }
        let mut resolved = Vec::with_capacity(task_ids.len());
        for reference in task_ids {
            resolved.push(resolve_task_reference(manager, ctx, reference).await?);
        }
        return Ok(resolved);
    }
    if let Some(task_id) = params.task_id.clone() {
        return Ok(vec![resolve_task_reference(manager, ctx, &task_id).await?]);
    }

    let mut tasks = filtered_tasks(manager, ctx, params, true).await;
    if params.latest.unwrap_or(false) {
        return tasks
            .first()
            .map(|task| vec![task.task_id.clone()])
            .ok_or_else(|| anyhow::anyhow!("No matching background tasks found for latest=true"));
    }

    tasks.retain(|task| task.status == BackgroundTaskStatus::Running);
    match tasks.as_slice() {
        [task] => Ok(vec![task.task_id.clone()]),
        [] => Err(anyhow::anyhow!(
            "task_id is required for {} action unless exactly one matching running task exists in this session. Try `wait action=\"list\" status_filter=\"running\" session_only=true` or pass latest=true.",
            action
        )),
        _ => Err(anyhow::anyhow!(
            "Multiple matching running tasks found; pass task_id, task_ids, or latest=true. Matching task IDs: {}",
            tasks
                .iter()
                .map(|task| task.task_id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

async fn wait_many_polling(
    manager: &background::BackgroundTaskManager,
    task_ids: &[String],
    max_wait: Duration,
    return_on_progress: bool,
    mode: &str,
) -> Result<(String, Vec<background::TaskStatusFile>)> {
    let deadline = Instant::now() + max_wait;
    let mut last_progress = std::collections::HashMap::new();
    for task_id in task_ids {
        if let Some(task) = manager.status(task_id).await {
            last_progress.insert(task_id.clone(), task.progress.clone());
        }
    }

    loop {
        let mut tasks = Vec::new();
        for task_id in task_ids {
            if let Some(task) = manager.status(task_id).await {
                tasks.push(task);
            }
        }

        if mode == "first_failure"
            && tasks
                .iter()
                .any(|task| matches!(task.status, BackgroundTaskStatus::Failed))
        {
            return Ok(("first_failure".to_string(), tasks));
        }
        if mode == "all" && tasks.iter().all(|task| is_terminal(&task.status)) {
            return Ok(("all_finished".to_string(), tasks));
        }
        if mode != "all" && tasks.iter().any(|task| is_terminal(&task.status)) {
            return Ok(("any_finished".to_string(), tasks));
        }
        if return_on_progress {
            for task in &tasks {
                let previous = last_progress.get(&task.task_id).cloned().unwrap_or(None);
                if task.progress != previous {
                    return Ok(("progress".to_string(), tasks));
                }
            }
        }

        if Instant::now() >= deadline {
            return Ok(("timeout".to_string(), tasks));
        }
        for task in &tasks {
            last_progress.insert(task.task_id.clone(), task.progress.clone());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[async_trait]
impl Tool for BgTool {
    fn name(&self) -> &str {
        "wait"
    }

    fn description(&self) -> &str {
        "Manage background tasks. Prefer action='wait' over polling or sleeping."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["list", "status", "output", "tail", "cancel", "cleanup", "retention", "watch", "delivery", "subscribe", "wait"],
                    "description": "Prefer wait to polling. watch = delivery."
                },
                "task_id": { "type": "string", "description": "Job ID or service name." },
                "task_ids": { "type": "array", "items": {"type":"string"} },
                "latest": { "type": "boolean" },
                "session_only": { "type": "boolean" },
                "status_filter": {
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" } }
                    ],
                    "description": "running, completed, failed, superseded, terminal or all."
                },
                "max_age_hours": { "type": "integer" },
                "dry_run": { "type": "boolean" },
                "notify": { "type": "boolean", "description": "Notify on completion (default true)." },
                "wake": { "type": "boolean", "description": "Wake on completion (default true)." },
                "stall_wake_seconds": { "type": "integer", "description": "Wake after inactivity (min 30s)." },
                "max_wait_seconds": { "type": "integer", "description": "Default 60, max 3600, zero checks now." },
                "return_on_progress": { "type": "boolean", "description": "Wake on progress (default true)." },
                "wait_mode": { "type": "string", "enum": ["any", "all", "first_failure"] },
                "children": { "type": "boolean" },
                "messages": { "type": "boolean" },
                "tail_lines": { "type": "integer", "description": "Preview last N lines." },
                "lines": { "type": "integer" },
                "include_output_preview": { "type": "boolean", "description": "Default on for failures." },
                "graceful_timeout_ms": { "type": "integer" }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: BgInput = serde_json::from_value(input)?;
        let action = resolve_action(&params)?;
        let manager = background::global();

        match action.as_str() {
            "list" => {
                let tasks = filtered_tasks(manager, &ctx, &params, false).await;
                if tasks.is_empty() {
                    return Ok(ToolOutput::new("No matching background tasks found.").with_title("wait list"));
                }

                let mut output = String::from("Background Tasks:\n\n");
                output.push_str(&format!(
                    "{:<12} {:<28} {:<10} {:<12} {:<10} {:<28} {}\n",
                    "TASK_ID", "NAME", "TOOL", "STATUS", "DURATION", "PROGRESS", "SESSION"
                ));
                output.push_str(&"-".repeat(121));
                output.push('\n');

                for task in &tasks {
                    let duration = task
                        .duration_secs
                        .map(|d| format!("{:.1}s", d))
                        .unwrap_or_else(|| "running".to_string());
                    let progress = task
                        .progress
                        .as_ref()
                        .map(|progress| crate::background::format_progress_display(progress, 10))
                        .unwrap_or_else(|| "-".to_string());
                    let display_name =
                        crate::message::background_task_display_label(&task.tool_name, task.display_name.as_deref());
                    output.push_str(&format!(
                        "{:<12} {:<28} {:<10} {:<12} {:<10} {:<28} {}\n",
                        task.task_id,
                        crate::util::truncate_str(&display_name, 28),
                        task.tool_name,
                        status_label(&task.status),
                        duration,
                        crate::util::truncate_str(&progress, 28),
                        &task.session_id[..8.min(task.session_id.len())]
                    ));
                }

                Ok(ToolOutput::new(output).with_title("wait list").with_metadata(json!({
                    "tasks": tasks.iter().map(|task| task_metadata(manager, task)).collect::<Vec<_>>(),
                    "count": tasks.len(),
                })))
            }

            "status" => {
                let task_ids = resolve_task_ids(manager, &ctx, &params, "status", true).await?;
                let mut tasks = Vec::new();
                let mut output = String::new();
                for task_id in task_ids {
                    let task = manager
                        .status(&task_id)
                        .await
                        .ok_or_else(|| anyhow::anyhow!("Task not found: {}", task_id))?;
                    if !output.is_empty() {
                        output.push_str("\n---\n");
                    }
                    output.push_str(&format_task_details(&task));
                    if matches!(task.status, BackgroundTaskStatus::Failed) {
                        crate::logging::warn(&format!(
                            "[tool:bg] task {} ({}) failed in session {} exit_code={:?} error={}",
                            task.task_id,
                            task.tool_name,
                            task.session_id,
                            task.exit_code,
                            task.error.as_deref().unwrap_or("<none>")
                        ));
                    }
                    tasks.push(task);
                }
                Ok(ToolOutput::new(output).with_title("wait status").with_metadata(json!({
                    "tasks": tasks.iter().map(|task| task_metadata(manager, task)).collect::<Vec<_>>(),
                    "task": tasks.first().map(|task| task_metadata(manager, task)),
                })))
            }

            "output" | "tail" => {
                let task_id = resolve_task_ids(manager, &ctx, &params, "output", false)
                    .await?
                    .remove(0);
                let tail = if action == "tail" {
                    Some(params.tail_lines.or(params.lines).unwrap_or(DEFAULT_TAIL_LINES))
                } else {
                    params.tail_lines.or(params.lines)
                };
                let output = manager.output(&task_id).await.ok_or_else(|| {
                    anyhow::anyhow!(
                        "Output not found for task: {}. Task may not exist or output file was deleted.",
                        task_id
                    )
                })?;
                let (rendered, truncated) = output_preview(&output, tail);
                let status = manager.status(&task_id).await;
                Ok(ToolOutput::new(rendered)
                    .with_title(format!("wait {} {}", action, task_id))
                    .with_metadata(json!({
                        "task_id": task_id,
                        "task": status.as_ref().map(|task| task_metadata(manager, task)),
                        "tail_lines": tail,
                        "truncated": truncated,
                        "output_bytes": output.len(),
                    })))
            }

            "cancel" => {
                let task_id = resolve_task_ids(manager, &ctx, &params, "cancel", false)
                    .await?
                    .remove(0);
                let grace = Duration::from_millis(params.graceful_timeout_ms.unwrap_or(400));
                match manager.cancel_with_grace(&task_id, grace).await? {
                    true => Ok(ToolOutput::new(format!("Task {} cancelled.", task_id))
                        .with_title(format!("wait cancel {}", task_id))
                        .with_metadata(
                            json!({"task_id": task_id, "cancelled": true, "graceful_timeout_ms": grace.as_millis()}),
                        )),
                    false => Err(anyhow::anyhow!("Task {} not found or already completed.", task_id)),
                }
            }

            "cleanup" => {
                let max_age = params.max_age_hours.unwrap_or(24);
                let filter = parse_status_filter(params.status_filter.as_ref());
                let dry_run = params.dry_run.unwrap_or(false);
                let result = manager.cleanup_filtered(max_age, &filter, dry_run).await?;
                Ok(ToolOutput::new(format!(
                    "{} {} old task files (older than {} hours). Skipped {} running task file(s).",
                    if dry_run { "Would remove" } else { "Removed" },
                    result.removed_files,
                    max_age,
                    result.skipped_running_files
                ))
                .with_title("wait cleanup")
                .with_metadata(json!({
                    "removed_files": result.removed_files,
                    "matched_files": result.matched_files,
                    "skipped_running_files": result.skipped_running_files,
                    "dry_run": dry_run,
                    "max_age_hours": max_age,
                    "policy": result.policy.as_str(),
                })))
            }

            "retention" => {
                let result = manager.enforce_artifact_budget().await;
                Ok(ToolOutput::new(format_retention_report(&result))
                    .with_title("wait retention")
                    .with_metadata(json!({
                        "policy": result.policy.as_str(),
                        "removed_files": result.removed_files,
                        "reclaimed_bytes": result.reclaimed_bytes,
                        "over_budget": result.over_budget,
                        "remaining_bytes": result.remaining_bytes,
                        "remaining_files": result.remaining_files,
                        "removed_task_ids": result.removed_task_ids,
                        "skipped_running_files": result.skipped_running_files,
                    })))
            }

            "watch" | "delivery" | "subscribe" => {
                let task_id = resolve_task_ids(manager, &ctx, &params, "delivery", false)
                    .await?
                    .remove(0);
                let notify = params.notify.unwrap_or_else(default_watch_notify);
                let wake = params.wake.unwrap_or_else(default_watch_wake);
                let stall_armed = match params.stall_wake_seconds {
                    Some(requested) => manager.arm_stall_watchdog(&task_id, requested).await,
                    None => None,
                };
                match manager.update_delivery(&task_id, notify, wake).await? {
                    Some(task) => {
                        let stall_line = match stall_armed {
                            Some(effective) => format!(
                                "\nStall watchdog: wake after {}s of no output/progress (resets on activity)",
                                effective
                            ),
                            None => String::new(),
                        };
                        Ok(ToolOutput::new(format!(
                            "Updated background task delivery for {}.\nStatus: {}\nNotify: {}\nWake: {}{}",
                            task_id,
                            status_label(&task.status),
                            task.notify,
                            task.wake,
                            stall_line
                        ))
                        .with_title(format!("wait delivery {}", task_id))
                        .with_metadata(json!({
                            "task_id": task.task_id,
                            "task": task_metadata(manager, &task),
                            "status": status_label(&task.status),
                            "notify": task.notify,
                            "wake": task.wake,
                            "stall_wake_seconds": stall_armed,
                        })))
                    }
                    None => Err(anyhow::anyhow!("Task not found: {}", task_id)),
                }
            }

            "wait" => {
                let mut sources = bg_wait::WaitSources {
                    children: params.children.unwrap_or(false),
                    messages: params.messages.unwrap_or(false),
                };
                // When waiting on `task` subagent job(s) and `messages` was not
                // explicitly disabled, arm IRC wakeup automatically so mid-run
                // child questions interrupt the parent wait immediately.
                let mut auto_resolved_task_ids: Option<Vec<String>> = None;
                if params.messages.is_none()
                    && !sources.any()
                    && crate::config::config().tools.irc
                    && crate::server::irc::local_peers::active_bus_for(&ctx.session_id).is_some()
                {
                    let explicit_tasks =
                        params.task_id.is_some() || params.task_ids.is_some() || params.latest.unwrap_or(false);
                    if explicit_tasks {
                        let resolved = resolve_task_ids(manager, &ctx, &params, "wait", true).await?;
                        let mut watching_task = false;
                        for task_id in &resolved {
                            if let Some(status) = manager.status(task_id).await
                                && status.tool_name == "task"
                            {
                                watching_task = true;
                                break;
                            }
                        }
                        if watching_task {
                            sources.messages = true;
                            auto_resolved_task_ids = Some(resolved);
                        } else {
                            auto_resolved_task_ids = Some(resolved);
                        }
                    }
                }
                if sources.any() {
                    // A caller waiting on children or messages usually names no
                    // task at all, so the task source is optional here: only an
                    // explicit task_id/task_ids/latest is resolved.
                    let explicit_tasks =
                        params.task_id.is_some() || params.task_ids.is_some() || params.latest.unwrap_or(false);
                    let task_ids = match auto_resolved_task_ids {
                        Some(resolved) => resolved,
                        None if explicit_tasks => resolve_task_ids(manager, &ctx, &params, "wait", true).await?,
                        None => Vec::new(),
                    };
                    let requested_wait = params.max_wait_seconds.unwrap_or(DEFAULT_WAIT_SECONDS);
                    let capped_wait = requested_wait.min(MAX_WAIT_SECONDS);
                    let mode = params.wait_mode.as_deref().unwrap_or("any");
                    let mode = if matches!(mode, "all" | "first_failure") {
                        mode
                    } else {
                        "any"
                    };
                    return bg_wait::wait_with_sources(
                        manager,
                        &ctx,
                        bg_wait::WaitRequest {
                            sources,
                            task_ids,
                            max_wait: Duration::from_secs(capped_wait),
                            mode: mode.to_string(),
                            return_on_progress: params
                                .return_on_progress
                                .unwrap_or_else(default_wait_return_on_progress),
                        },
                    )
                    .await;
                }
                let task_ids = match auto_resolved_task_ids {
                    Some(resolved) => resolved,
                    None => resolve_task_ids(manager, &ctx, &params, "wait", true).await?,
                };
                let requested_wait = params.max_wait_seconds.unwrap_or(DEFAULT_WAIT_SECONDS);
                let capped_wait = requested_wait.min(MAX_WAIT_SECONDS);
                let wait_duration = Duration::from_secs(capped_wait);

                if task_ids.len() > 1 {
                    let mode = params.wait_mode.as_deref().unwrap_or("any");
                    let mode = if matches!(mode, "all" | "first_failure") {
                        mode
                    } else {
                        "any"
                    };
                    let (reason, tasks) = wait_many_polling(
                        manager,
                        &task_ids,
                        wait_duration,
                        params
                            .return_on_progress
                            .unwrap_or_else(default_wait_return_on_progress),
                        mode,
                    )
                    .await?;
                    let mut output = format!("Multi-task wait returned: {}\nMode: {}\n\n", reason, mode);
                    for task in &tasks {
                        output.push_str(&format!(
                            "- {} · {} · {}\n",
                            task.task_id,
                            crate::message::background_task_display_label(
                                &task.tool_name,
                                task.display_name.as_deref()
                            ),
                            status_label(&task.status)
                        ));
                    }
                    return Ok(ToolOutput::new(output)
                        .with_title("wait multiple")
                        .with_metadata(json!({
                            "wait_reason": reason,
                            "wait_mode": mode,
                            "timed_out": reason == "timeout",
                            "max_wait_seconds": capped_wait,
                            "tasks": tasks.iter().map(|task| task_metadata(manager, task)).collect::<Vec<_>>(),
                        })));
                }

                let Some(task_id) = task_ids.into_iter().next() else {
                    return Err(anyhow::anyhow!("Missing task_id; provide a task_id or use latest=true"));
                };
                match manager
                    .wait(
                        &task_id,
                        wait_duration,
                        params
                            .return_on_progress
                            .unwrap_or_else(default_wait_return_on_progress),
                    )
                    .await
                {
                    Some(wait_result) => {
                        let task = wait_result.task;
                        let reason = wait_result.reason;
                        let reason_str = wait_reason_label(reason);
                        let mut output = match reason {
                            background::BackgroundTaskWaitReason::AlreadyFinished => {
                                "Background task was already finished.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Finished => {
                                "Background task finished.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Progress => {
                                "Background task emitted a progress event.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Checkpoint => {
                                "Background task emitted a checkpoint event.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Stalled => {
                                "Background task stall watchdog fired: no output or progress for its stall window. The task is still running; inspect it and decide whether to keep waiting or cancel.\n\n".to_string()
                            }
                            background::BackgroundTaskWaitReason::Timeout => format!(
                                "No terminal event before max wait of {}s. Check again with `wait action=\"wait\" task_id=\"{}\"` or inspect status/output.\n\n",
                                capped_wait, task_id
                            ),
                        };
                        output.push_str(&format_task_details(&task));
                        if requested_wait > MAX_WAIT_SECONDS {
                            output.push_str(&format!(
                                "Requested wait was capped from {}s to {}s.\n",
                                requested_wait, MAX_WAIT_SECONDS
                            ));
                        }

                        let include_preview = params.include_output_preview.unwrap_or({
                            task.tool_name == "task"
                                || matches!(task.status, BackgroundTaskStatus::Failed)
                                || matches!(reason, background::BackgroundTaskWaitReason::Finished)
                        });
                        let mut preview_meta = Value::Null;
                        if include_preview && let Some(full_output) = manager.output(&task.task_id).await {
                            let tail = Some(params.tail_lines.or(params.lines).unwrap_or(DEFAULT_WAIT_PREVIEW_LINES));
                            let (preview, truncated) = output_preview(&full_output, tail);
                            if !preview.trim().is_empty() {
                                output.push_str("\nOutput preview:\n```text\n");
                                output.push_str(&preview);
                                if !preview.ends_with('\n') {
                                    output.push('\n');
                                }
                                output.push_str("```\n");
                            }
                            preview_meta = json!({
                                "tail_lines": tail,
                                "truncated": truncated,
                                "output_bytes": full_output.len(),
                            });
                        }

                        Ok(ToolOutput::new(output)
                            .with_title(format!("wait {}", task_id))
                            .with_metadata(json!({
                                "task_id": task.task_id,
                                "task": task_metadata(manager, &task),
                                "display_name": task.display_name,
                                "status": status_label(&task.status),
                                "wait_reason": reason_str,
                                "timed_out": matches!(reason, background::BackgroundTaskWaitReason::Timeout),
                                "max_wait_seconds": capped_wait,
                                "return_on_progress": params.return_on_progress.unwrap_or_else(default_wait_return_on_progress),
                                "exit_code": task.exit_code,
                                "progress": task.progress,
                                "progress_event": wait_result.progress_event,
                                "event_record": wait_result.event_record,
                                "output_preview": preview_meta,
                            })))
                    }
                    None => Err(anyhow::anyhow!("Task not found: {}", task_id)),
                }
            }

            _ => Err(anyhow::anyhow!(
                "Unknown action: {}. Valid actions: list, status, output, tail, cancel, cleanup, retention, watch, delivery, subscribe, wait",
                action
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Result, anyhow};

    #[test]
    fn resolve_action_infers_retention_from_intent() -> Result<()> {
        let params: BgInput = serde_json::from_value(json!({
            "intent": "Check the background artifact budget"
        }))?;

        assert_eq!(resolve_action(&params)?, "retention");
        Ok(())
    }

    #[test]
    fn schema_advertises_retention_action() -> Result<()> {
        let schema = BgTool::new().parameters_schema();
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .ok_or_else(|| anyhow!("action should define an enum"))?;
        assert!(actions.iter().any(|value| value == "retention"));
        Ok(())
    }

    #[test]
    fn retention_report_names_policy_reclaimed_bytes_and_budget_pressure() {
        let result = background::BackgroundCleanupResult {
            matched_files: 6,
            removed_files: 4,
            skipped_running_files: 2,
            policy: background::ArtifactRetentionPolicy::Rotate,
            reclaimed_bytes: 2_048,
            over_budget: true,
            remaining_bytes: 9_000,
            remaining_files: 3,
            removed_task_ids: vec!["task-a".to_string(), "task-b".to_string()],
        };

        let report = format_retention_report(&result);

        assert!(report.contains("retention (rotate)"), "report={report}");
        assert!(report.contains("reclaimed 2048 bytes"), "report={report}");
        assert!(
            report.contains("Remaining: 9000 bytes across 3 file(s)"),
            "report={report}"
        );
        assert!(report.contains("Removed tasks: task-a, task-b"), "report={report}");
        assert!(
            report.contains("Budget is still exceeded by the protected set"),
            "report={report}"
        );
    }

    #[test]
    fn retention_report_stays_quiet_when_within_budget() {
        let result = background::BackgroundCleanupResult {
            matched_files: 0,
            removed_files: 0,
            skipped_running_files: 0,
            policy: background::ArtifactRetentionPolicy::Preserve,
            reclaimed_bytes: 0,
            over_budget: false,
            remaining_bytes: 128,
            remaining_files: 2,
            removed_task_ids: Vec::new(),
        };

        let report = format_retention_report(&result);

        assert!(report.contains("retention (preserve)"));
        assert!(!report.contains("Budget is still exceeded"));
        assert!(!report.contains("Removed tasks"));
    }

    #[test]
    fn status_filter_schema_any_of_branches_have_types() -> Result<()> {
        let schema = BgTool::new().parameters_schema();
        let branches = schema["properties"]["status_filter"]["anyOf"]
            .as_array()
            .ok_or_else(|| anyhow!("status_filter should define anyOf branches"))?;

        assert_eq!(branches[0]["type"], json!("string"));
        assert_eq!(branches[1]["type"], json!("array"));
        assert_eq!(branches[1]["items"]["type"], json!("string"));
        Ok(())
    }

    #[test]
    fn resolve_action_infers_wait_from_intent_only_call() -> Result<()> {
        let params: BgInput = serde_json::from_value(json!({
            "intent": "Wait for library tests",
            "latest": true
        }))?;

        assert_eq!(resolve_action(&params)?, "wait");
        Ok(())
    }

    #[test]
    fn resolve_action_reports_clear_error_when_missing_and_not_inferable() -> Result<()> {
        let params: BgInput = serde_json::from_value(json!({
            "intent": "Background task",
        }))?;

        let err = resolve_action(&params).expect_err("action should be required");
        assert!(err.to_string().contains("Missing required wait action"), "err={err:?}");
        Ok(())
    }
}
