//! `schedule`: hand a task to this session, a child of it or the ambient agent
//! at a later time, once or again and again.

use super::super::{Tool, ToolContext, ToolOutput};
use super::{nudge_schedule_runner, parse_priority, timezone};
use crate::ambient::{AmbientManager, Repeat, ScheduleRequest, ScheduleTarget, ScheduledItem};
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_time::{Duration as TimeDelta, Timestamp};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub struct ScheduleTool;

impl Default for ScheduleTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ScheduleTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleToolInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    schedule_id: Option<String>,
    #[serde(default)]
    task: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::super::serde_coerce::opt_u32_from_string_or_number"
    )]
    wake_in_minutes: Option<u32>,
    #[serde(default)]
    wake_at: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::super::serde_coerce::opt_u32_from_string_or_number"
    )]
    every_minutes: Option<u32>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    relevant_files: Vec<String>,
    #[serde(default)]
    background_context: Option<String>,
    #[serde(default)]
    success_criteria: Option<String>,
    #[serde(default)]
    target: Option<String>,
}

#[async_trait]
impl Tool for ScheduleTool {
    fn name(&self) -> &str {
        "schedule"
    }

    fn description(&self) -> &str {
        "Schedule, repeat, list, or cancel future tasks."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["create", "list", "cancel"],
                    "description": "Action to perform. Defaults to create for backwards compatibility."
                },
                "schedule_id": {
                    "type": "string",
                    "description": "Scheduled task ID. Required for action=cancel."
                },
                "task": {
                    "type": "string",
                    "description": "Task. Required for action=create."
                },
                "wake_in_minutes": { "type": "integer" },
                "wake_at": { "type": "string" },
                "every_minutes": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Repeat the task in this session, for 7 days at most. Cancel it when it is done."
                },
                "priority": {
                    "type": "string",
                    "enum": ["low", "normal", "high"]
                },
                "relevant_files": {
                    "type": "array",
                    "items": { "type": "string" }
                },
                "background_context": {
                    "type": "string",
                    "description": "Optional background context for the scheduled task."
                },
                "success_criteria": { "type": "string" },
                "target": {
                    "type": "string",
                    "enum": ["resume", "spawn", "ambient"],
                    "description": "Delivery target. Defaults to resuming this session; 'spawn' runs one new child session."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: ScheduleToolInput = serde_json::from_value(input)?;

        match params.action.as_deref().unwrap_or("create") {
            "create" => self.execute_create(params, ctx).await,
            "list" => self.execute_list().await,
            "cancel" => self.execute_cancel(params).await,
            other => anyhow::bail!("Invalid action '{}'. Expected one of: create, list, cancel", other),
        }
    }
}

impl ScheduleTool {
    async fn execute_create(&self, params: ScheduleToolInput, ctx: ToolContext) -> Result<ToolOutput> {
        let task = params
            .task
            .clone()
            .ok_or_else(|| anyhow::anyhow!("task is required for action=create"))?;

        // A repeated task that names no start is due after one interval.
        let wake_in_minutes = params.wake_in_minutes.or(params.every_minutes);
        if wake_in_minutes.is_none() && params.wake_at.is_none() {
            anyhow::bail!(
                "wake_in_minutes, wake_at or every_minutes is required. \
                 This tool is for scheduling future tasks."
            );
        }

        let wake_at = params
            .wake_at
            .as_deref()
            .map(|ts| timezone::parse_wake_at_for_session(ts, &ctx.session_id))
            .transpose()?;

        let working_dir = ctx.working_dir.as_ref().map(|p| p.display().to_string());

        let git_branch = ctx.working_dir.as_deref().and_then(git_branch);

        let target = parse_schedule_target(params.target.as_deref(), &ctx.session_id)?;
        let target_summary = format_schedule_target(&target);
        let repeat = params
            .every_minutes
            .map(|minutes| repeat_every(minutes, &target))
            .transpose()?;

        let request = ScheduleRequest {
            wake_in_minutes,
            wake_at,
            context: task.clone(),
            priority: parse_priority(params.priority.as_deref()),
            target,
            created_by_session: ctx.session_id.clone(),
            working_dir: working_dir.clone(),
            task_description: Some(task.clone()),
            relevant_files: params.relevant_files.clone(),
            git_branch,
            additional_context: {
                let mut parts = Vec::new();
                if let Some(ref bg) = params.background_context {
                    parts.push(format!("Background: {}", bg));
                }
                if let Some(ref sc) = params.success_criteria {
                    parts.push(format!("Success criteria: {}", sc));
                }
                parts.push(format!("Scheduled by session: {}", ctx.session_id));
                Some(parts.join("\n"))
            },
            repeat: repeat.clone(),
        };

        let mut manager = AmbientManager::new()?;
        let id = manager.schedule(request)?;
        nudge_schedule_runner();

        let when = if let Some(ts) = wake_at {
            format!("at {}", timezone::format_scheduled_time(ts, Some(&ctx.session_id)))
        } else if let Some(mins) = wake_in_minutes {
            format!("in {}", crate::ambient::format_minutes_human(mins))
        } else {
            "unspecified".to_string()
        };

        let mut summary = format!("Scheduled task '{}' to run {} (id: {})", task, when, id);
        if let Some(ref wd) = working_dir {
            summary.push_str(&format!("\nWorking directory: {}", wd));
        }
        if !params.relevant_files.is_empty() {
            summary.push_str(&format!("\nRelevant files: {}", params.relevant_files.join(", ")));
        }
        summary.push_str(&format!("\nTarget: {}", target_summary));
        if let Some(repeat) = &repeat {
            summary.push_str(&format!("\nRepeats {}", describe_repeat(repeat, &ctx.session_id)));
        }

        Ok(ToolOutput::new(summary).with_title(format!("scheduled: {}", task)))
    }

    async fn execute_list(&self) -> Result<ToolOutput> {
        let manager = AmbientManager::new()?;
        let mut items: Vec<&ScheduledItem> = manager.queue().items().iter().collect();
        items.sort_by_key(|item| item.scheduled_for);

        if items.is_empty() {
            return Ok(ToolOutput::new("No scheduled tasks."));
        }

        let mut summary = format!("{} scheduled task(s):", items.len());
        for item in items {
            summary.push('\n');
            summary.push_str(&format_scheduled_item(item));
        }

        Ok(ToolOutput::new(summary).with_title("scheduled tasks"))
    }

    async fn execute_cancel(&self, params: ScheduleToolInput) -> Result<ToolOutput> {
        let id = params
            .schedule_id
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("schedule_id is required for action=cancel"))?;

        let mut manager = AmbientManager::new()?;
        let Some(item) = manager.cancel_schedule(id)? else {
            anyhow::bail!("No scheduled task found with id '{}'", id);
        };
        nudge_schedule_runner();

        Ok(ToolOutput::new(format!(
            "Cancelled scheduled task '{}' set to run at {} (id: {})",
            item.task_description.as_deref().unwrap_or(&item.context),
            timezone::format_scheduled_time(item.scheduled_for, None),
            item.id
        ))
        .with_title(format!("cancelled: {}", item.id)))
    }
}

/// The branch checked out in `dir`, when that is a repository.
fn git_branch(dir: &Path) -> Option<String> {
    let mut git = std::process::Command::new("git");
    git.args(["rev-parse", "--abbrev-ref", "HEAD"]).current_dir(dir);
    match git.output() {
        Ok(answer) if answer.status.success() => Some(String::from_utf8_lossy(&answer.stdout).trim().to_owned()),
        _ => None,
    }
}

fn parse_schedule_target(s: Option<&str>, session_id: &str) -> Result<ScheduleTarget> {
    Ok(match s {
        Some("ambient") => ScheduleTarget::Ambient,
        Some("spawn") => ScheduleTarget::Spawn {
            parent_session_id: session_id.to_string(),
        },
        Some("resume") | None => ScheduleTarget::Session {
            session_id: session_id.to_string(),
        },
        Some(other) => anyhow::bail!("Invalid target '{}'. Expected one of: resume, spawn, ambient", other),
    })
}

fn repeat_every(minutes: u32, target: &ScheduleTarget) -> Result<Repeat> {
    anyhow::ensure!(
        matches!(target, ScheduleTarget::Session { .. }),
        "every_minutes repeats a task in this session; leave out target"
    );
    let every = TimeDelta::minutes(i64::from(minutes));
    anyhow::ensure!(
        (Repeat::SHORTEST..=Repeat::LIFETIME).contains(&every),
        "every_minutes is 1 to {}",
        Repeat::LIFETIME.whole_minutes()
    );
    Ok(Repeat::new(every, Timestamp::now(), None))
}

/// How a task repeats in English (for LLM tool output), with the end in the session's timezone.
pub(crate) fn describe_repeat(repeat: &Repeat, session_id: &str) -> String {
    describe_repeat_in(repeat, session_id, horon_agent_tool_types::Language::En)
}

/// How a task repeats in `lang`, with the end in the session's timezone.
pub(crate) fn describe_repeat_in(repeat: &Repeat, session_id: &str, lang: horon_agent_tool_types::Language) -> String {
    let every = repeat.describe_in(lang);
    let until = timezone::format_scheduled_time(repeat.until, Some(session_id));
    crate::i18n::in_language!(
        lang,
        "{every}, until {until}",
        "{every}, {until}까지",
        "{every}、{until} まで",
        "{every}，直到 {until}",
        "{every}, hasta {until}",
    )
}

fn format_schedule_target(target: &ScheduleTarget) -> String {
    match target {
        ScheduleTarget::Ambient => "ambient agent".to_string(),
        ScheduleTarget::Session { session_id } => format!("resume session {}", session_id),
        ScheduleTarget::Spawn { parent_session_id } => {
            format!("spawn one child session from {}", parent_session_id)
        }
    }
}

fn format_scheduled_item(item: &ScheduledItem) -> String {
    format!(
        "- {} | {}{} | {:?} | {} | {}",
        item.id,
        timezone::format_scheduled_time(item.scheduled_for, None),
        item.repeat
            .as_ref()
            .map_or_else(String::new, |repeat| format!(", {}", repeat.describe())),
        item.priority,
        format_schedule_target(&item.target),
        item.task_description.as_deref().unwrap_or(&item.context)
    )
}
