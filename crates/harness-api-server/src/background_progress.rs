//! Parsing background-task notifications into a typed progress event.
//!
//! The daemon's only channel for background work is a `notification` carrying
//! the markdown its own UI renders (`format_background_task_progress_markdown`
//! and `format_background_task_notification_markdown` in `horon-agent-base`). This
//! module reads the two facts an API client actually needs out of that prose:
//! which task, and how far along. A task child's completion also carries what
//! it produced, so a client can keep the result after the row finishes;
//! ordinary work keeps its header-only summary.
//!
//! Kept as a hand-written scanner rather than a dependency on the app core:
//! the bridge is a thin translation layer, and pulling the whole application
//! foundation in to read one header line would make it anything but.

use horon_agent_harness_api::ApiEvent;

/// A background task's state, as far as a notification revealed it.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundProgress {
    pub session_id: String,
    pub task_id: String,
    pub label: String,
    pub percent: Option<f32>,
    pub summary: String,
    pub done: bool,
}

impl BackgroundProgress {
    pub fn into_event(self) -> ApiEvent {
        ApiEvent::BackgroundProgress {
            session_id: self.session_id,
            task_id: self.task_id,
            label: self.label,
            percent: self.percent,
            summary: self.summary,
            done: self.done,
        }
    }
}

/// Translate live process output, or a monitor's report, for the session still
/// attached to this connection.
pub(crate) fn output_notice(event: &serde_json::Value, attached: Option<&str>) -> Option<ApiEvent> {
    let owner = event["from_session"].as_str()?;
    if Some(owner) != attached
        || !matches!(event["from_name"].as_str(), Some("bash" | "monitor"))
        || event["notification_type"]["kind"] != "message"
    {
        return None;
    }
    background_output(owner, event["message"].as_str()?)
}

/// Translate what an awaited swarm child brought back: the outcome when the agent
/// goes on with it, or the whole report when only the user is told. The line that
/// names the schedule behind a turn comes the same way.
pub(crate) fn report_notice(event: &serde_json::Value, attached: &str) -> Option<ApiEvent> {
    let text = event["notification_type"]["tldr"]
        .as_str()
        .or(event["message"].as_str())?;
    background_output(attached, text)
}

/// Say that the daemon summarized the older part of the conversation: from here
/// on the model has the summary in its place. When there was no time or model for
/// a summary, the oldest messages only leave the model's context. The daemon also
/// sends `auto_recovery` before it repeats a refused request, with no figures; what
/// it did about old messages follows as an event of its own.
pub(crate) fn compaction_notice(event: &serde_json::Value, attached: &str) -> Option<ApiEvent> {
    let trigger = event["trigger"].as_str().unwrap_or("");
    if trigger == "auto_recovery" {
        return None;
    }
    let tokens = |field: &str| event[field].as_u64().map(|tokens| tokens.div_ceil(1000));
    let sizes = match (tokens("pre_tokens"), tokens("post_tokens")) {
        (Some(before), Some(after)) if after < before => format!(" (about {before}k → {after}k tokens)"),
        _ => String::new(),
    };
    let done = if matches!(trigger, "hard_compact" | "lossy_emergency") {
        "Left out the oldest messages to make room, without a summary"
    } else {
        "Summarized the earlier conversation to make room"
    };
    background_output(attached, &format!("{done}{sizes}"))
}

fn background_output(owner: &str, text: &str) -> Option<ApiEvent> {
    Some(ApiEvent::BackgroundOutput {
        session_id: owner.to_owned(),
        text: text.to_owned(),
    })
}

/// Read a background-task progress tick or completion out of a notification
/// body, or `None` when the notification is about something else (a DM, a file
/// conflict, shared context).
pub fn parse_background_notification(message: &str) -> Option<BackgroundProgress> {
    let normalized = message.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    let mut lines = trimmed.lines();
    let header = lines.next()?.trim();

    // Order matters: the progress header is a prefix-extension of the
    // completion header, so the longer marker is tested first.
    if let Some(rest) = header.strip_prefix("**Background task progress** ") {
        let (task_id, rest) = split_backticked(rest)?;
        let label = header_label(rest);
        // The detail is either inline after another ` · ` or on the body line.
        let detail = inline_detail(rest).map(str::to_string).or_else(|| {
            let body = lines
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (!body.is_empty()).then_some(body)
        })?;
        let summary = clean_summary(&detail);
        return Some(BackgroundProgress {
            session_id: String::new(),
            task_id,
            label,
            percent: parse_percent(&summary),
            summary,
            done: false,
        });
    }

    if let Some(rest) = header.strip_prefix("**Background task** ") {
        let (task_id, rest) = split_backticked(rest)?;
        let label = header_label(rest);
        // The completion header is `label · status · 1.2s · exit 0`; the status
        // and duration are the whole story for a finished task, and a task
        // child's body adds the result its row keeps.
        let summary = rest
            .split(" · ")
            .skip(1)
            .collect::<Vec<_>>()
            .join(" · ")
            .trim()
            .to_string();
        let summary = if is_task_label(&label) {
            let body = lines.map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>();
            task_completion_summary(&summary, &body)
        } else if summary.is_empty() {
            "finished".to_string()
        } else {
            summary
        };
        return Some(BackgroundProgress {
            session_id: String::new(),
            task_id,
            label,
            percent: None,
            summary,
            done: true,
        });
    }

    None
}

/// Split a leading `` `task id` `` off the header, returning it and the rest.
fn split_backticked(rest: &str) -> Option<(String, &str)> {
    let rest = rest.strip_prefix('`')?;
    let (id, tail) = rest.split_once('`')?;
    if id.trim().is_empty() {
        return None;
    }
    Some((
        id.trim().to_string(),
        tail.trim_start().trim_start_matches('·').trim_start(),
    ))
}

/// The prefix the agent's `task` tool gives every child's display name.
const TASK_LABEL_PREFIX: &str = "task: ";

/// Whether a display name belongs to a task child rather than ordinary work.
fn is_task_label(label: &str) -> bool {
    label
        .strip_prefix(TASK_LABEL_PREFIX)
        .is_some_and(|name| !name.trim().is_empty())
}

/// Fold a task child's completion body into the one-line summary its row reads.
///
/// Ordinary background work keeps its header-only summary; a task child also
/// carries what it produced, so the result stays readable after the row is
/// done. The body is the daemon's completion markdown: an optional failure
/// line, a fenced preview, and a full-output pointer.
fn task_completion_summary(status: &str, body: &[&str]) -> String {
    let failure = body.iter().find_map(|line| {
        line.strip_prefix("_Failure:_ ")
            .or_else(|| line.strip_prefix("_Failure:_"))
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
    });
    let preview = fenced_preview(body).or_else(|| loose_preview(body));
    let status = status.to_ascii_lowercase();
    if status.contains("failed") {
        let reason = failure.or(preview.as_deref()).unwrap_or("task failed");
        format!("failed: {}", one_line(reason))
    } else if status.contains("superseded") || status.contains("cancelled") {
        "cancelled".to_string()
    } else if let Some(preview) = preview {
        format!("result: {}", one_line(&preview))
    } else {
        "completed".to_string()
    }
}

/// The text in the completion's fenced preview block, when it has one.
fn fenced_preview(body: &[&str]) -> Option<String> {
    let start = body.iter().position(|line| line.starts_with("```"))?;
    let mut lines = Vec::new();
    for line in body.iter().skip(start + 1) {
        if line.starts_with("```") {
            break;
        }
        lines.push(*line);
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Completion body text outside the failure line and the full-output pointer.
fn loose_preview(body: &[&str]) -> Option<String> {
    let lines: Vec<&str> = body
        .iter()
        .copied()
        .filter(|line| {
            !line.starts_with("_Failure:_") && !line.starts_with("_Full output:_") && *line != "_No output captured._"
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// One line for a summary: previews carry newlines, the event does not.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The task's human label: the display name when the header carries one
/// (`` `Model list refresh` (`catalog`) ``), else the tool name.
fn header_label(rest: &str) -> String {
    let first = rest.split(" · ").next().unwrap_or(rest).trim();
    let mut parts = first.split('`').filter(|part| !part.trim().is_empty());
    parts
        .next()
        .map(|label| label.trim().to_string())
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| "background task".to_string())
}

/// A progress detail written on the header line rather than the body.
fn inline_detail(rest: &str) -> Option<&str> {
    let (_, detail) = rest.split_once(" · ")?;
    let detail = detail.trim();
    (!detail.is_empty()).then_some(detail)
}

/// Strip the ASCII bar and the `(reported)` provenance suffix: a client draws
/// its own bar, and where the number came from is not a status line.
fn clean_summary(detail: &str) -> String {
    let mut summary = detail.trim();
    if let Some((bar, rest)) = summary.split_once("] ")
        && bar.starts_with('[')
        && bar[1..].chars().all(|ch| matches!(ch, '#' | '-'))
    {
        summary = rest.trim();
    }
    for source in ["reported", "parsed", "estimated"] {
        if let Some(stripped) = summary.strip_suffix(&format!(" ({source})")) {
            summary = stripped.trim();
            break;
        }
    }
    summary.to_string()
}

/// The first percentage in a summary, e.g. `42%` in `42% · Running tests`.
fn parse_percent(summary: &str) -> Option<f32> {
    let index = summary.find('%')?;
    let digits: String = summary[..index]
        .chars()
        .rev()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect();
    let digits: String = digits.chars().rev().collect();
    digits.parse::<f32>().ok().map(|percent| percent.clamp(0.0, 100.0))
}
