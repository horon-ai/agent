//! Native Rust port of Horon's live Tern presentation (`subagent_spawned`,
//! `subagent_state_update`, child transcripts/tools, generated image previews,
//! background terminal jobs, and batch progress).
//!
//! Strictly active only for direct Tern clients that did not send
//! `_meta["horon-agent"].taskTranscript = true` (meaning no external `acp.py` /
//! `live.py` proxy is wrapping stdout).

use crate::acp_render::base64_encode;
use crate::bus::{BatchProgress, BatchSubcallState};
use crate::protocol::{BackgroundWorkEvent, NotificationType, ServerEvent, SwarmMemberStatus};
use crate::session::{RenderedImage, RenderedImageAnchor, RenderedImageSource};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_BASE64_LEN: usize = 4 * MAX_IMAGE_BYTES.div_ceil(3);
const FINISHED_CAPACITY: usize = 128;

#[derive(Default)]
struct ChildState {
    id: String,
    sequence: u64,
    tail: String,
    tools: HashMap<String, VecDeque<String>>,
}

/// Per-session live translator from Horon daemon events to Tern ACP updates.
pub(crate) struct TernLive {
    session_id: String,
    home: Option<PathBuf>,
    children: HashMap<String, ChildState>,
    finished_order: VecDeque<String>,
    finished: HashSet<String>,
    tasks: HashMap<String, String>,
    generators: HashSet<String>,
    images: HashSet<String>,
}

impl TernLive {
    pub(crate) fn new(session_id: String, home: Option<PathBuf>) -> Self {
        Self {
            session_id,
            home,
            children: HashMap::new(),
            finished_order: VecDeque::new(),
            finished: HashSet::new(),
            tasks: HashMap::new(),
            generators: HashSet::new(),
            images: HashSet::new(),
        }
    }

    pub(crate) fn set_session_id(&mut self, session_id: &str) {
        if self.session_id != session_id {
            self.session_id = session_id.to_owned();
        }
    }

    /// Translate daemon events that carry Tern-native live state.
    ///
    /// Returns `(consumed, updates)` where each update pair is
    /// `(target_session_id, update_value)`.
    pub(crate) fn on_server_event(
        &mut self,
        event: &ServerEvent,
        include_terminal_bg: bool,
        v2: bool,
    ) -> (bool, Vec<(String, Value)>) {
        let mut out = Vec::new();
        match event {
            ServerEvent::Notification {
                from_session,
                from_name,
                notification_type,
                message,
            } if from_session == "background_task" => {
                self.handle_background_notification(from_name.as_deref(), notification_type, message, v2, &mut out);
                (true, out)
            }
            ServerEvent::SwarmStatus { members } => {
                self.handle_swarm_status(members, v2, &mut out);
                (true, out)
            }
            ServerEvent::SidePaneImages { session_id, images } => {
                if session_id == &self.session_id {
                    self.handle_side_pane_images(images, v2, &mut out);
                }
                (true, out)
            }
            ServerEvent::BatchProgress { progress } => {
                if progress.session_id == self.session_id {
                    self.handle_batch_progress(progress, &mut out);
                }
                (true, out)
            }
            ServerEvent::BackgroundWork(work) if include_terminal_bg && work.kind == "terminal" => {
                self.handle_terminal_work(work, &mut out);
                (true, out)
            }
            _ => (false, out),
        }
    }

    /// Track `task` prompts and `generate_image` calls across `tool_call` /
    /// `tool_call_update` frames and emit subagent/image updates on completion.
    pub(crate) fn on_tool_update(
        &mut self,
        original: Option<&str>,
        update: &Value,
        allow_disk_images: bool,
        v2: bool,
    ) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let Some(call_id) = update.get("toolCallId").and_then(Value::as_str) else {
            return out;
        };
        if original == Some("task")
            && let Some(tasks) = update
                .get("rawInput")
                .and_then(|input| input.get("tasks"))
                .and_then(Value::as_array)
        {
            for (index, task) in tasks.iter().enumerate() {
                let Some(obj) = task.as_object() else {
                    continue;
                };
                let Some(prompt) = obj.get("task").and_then(Value::as_str) else {
                    continue;
                };
                let label = match obj.get("name").and_then(Value::as_str) {
                    Some(name) if !name.is_empty() => name.to_owned(),
                    _ => {
                        let agent = obj.get("agent").and_then(Value::as_str).unwrap_or("default");
                        format!("{agent}-{}", index + 1)
                    }
                };
                self.tasks.insert(label, prompt.to_owned());
            }
        }
        if original == Some("generate_image") {
            self.generators.insert(call_id.to_owned());
        }
        let Some(output) = update
            .get("rawOutput")
            .and_then(|raw| raw.get("output"))
            .and_then(Value::as_str)
        else {
            return out;
        };
        if allow_disk_images
            && self.generators.contains(call_id)
            && !self.images.contains(call_id)
            && update.get("status").and_then(Value::as_str) == Some("completed")
            && let Some(home) = self.home.as_deref()
        {
            emit_generated_files(&self.session_id, output, home, v2, &mut out);
        }
        self.generators.remove(call_id);
        self.images.remove(call_id);
        if original != Some("task") {
            return out;
        }
        let parsed = match serde_json::from_str::<Value>(output) {
            Ok(value) => value,
            Err(_) => return out,
        };
        let Some(rows) = parsed.get("tasks").and_then(Value::as_array) else {
            return out;
        };
        for row in rows {
            let Some(obj) = row.as_object() else {
                continue;
            };
            let Some(job) = obj
                .get("task_id")
                .or_else(|| obj.get("session_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            if self.finished.contains(job) {
                continue;
            }
            let label = obj.get("name").and_then(Value::as_str).unwrap_or(job);
            let name = label.strip_prefix("task: ").unwrap_or(label);
            let prompt = self.tasks.remove(name);
            self.spawn(job, name, prompt.as_deref(), &mut out);
            if let Some(state) = obj.get("status").and_then(Value::as_str)
                && matches!(state, "completed" | "failed" | "cancelled")
            {
                let answer = obj
                    .get("result")
                    .or_else(|| obj.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                self.finish(job, state, answer, v2, &mut out);
            }
        }
        out
    }

    fn spawn(&mut self, job: &str, label: &str, task: Option<&str>, out: &mut Vec<(String, Value)>) {
        if self.children.contains_key(job) {
            return;
        }
        let child_id = format!("{}/task/{job}", self.session_id);
        let prompt = task.filter(|s| !s.is_empty()).unwrap_or(label);
        self.children.insert(
            job.to_owned(),
            ChildState {
                id: child_id.clone(),
                sequence: 0,
                tail: String::new(),
                tools: HashMap::new(),
            },
        );
        out.push((
            self.session_id.clone(),
            json!({
                "sessionUpdate": "subagent_spawned",
                "subagentSessionId": child_id,
                "name": label,
                "task": prompt,
                "prompt": prompt,
            }),
        ));
    }

    fn finish(&mut self, job: &str, state: &str, answer: &str, v2: bool, out: &mut Vec<(String, Value)>) {
        let Some(child) = self.children.remove(job) else {
            return;
        };
        if self.finished.insert(job.to_owned()) {
            self.finished_order.push_back(job.to_owned());
            while self.finished_order.len() > FINISHED_CAPACITY {
                if let Some(evicted) = self.finished_order.pop_front() {
                    self.finished.remove(&evicted);
                }
            }
        }
        if !answer.is_empty() && !child.tail.trim_end().ends_with(answer.trim_end()) {
            let delta = if answer.starts_with(&child.tail) {
                &answer[child.tail.len()..]
            } else {
                answer
            };
            if !delta.is_empty() {
                out.push((child.id.clone(), text_chunk(&child.id, delta, v2)));
            }
        }
        out.push((
            self.session_id.clone(),
            json!({
                "sessionUpdate": "subagent_state_update",
                "subagentSessionId": child.id,
                "state": state,
            }),
        ));
    }

    fn handle_background_notification(
        &mut self,
        from_name: Option<&str>,
        notification_type: &NotificationType,
        message: &str,
        v2: bool,
        out: &mut Vec<(String, Value)>,
    ) {
        if let NotificationType::Message {
            scope: Some(scope),
            tldr,
        } = notification_type
            && scope == "task_transcript"
        {
            let Some(job) = tldr.as_deref().filter(|id| !id.is_empty()) else {
                return;
            };
            if self.finished.contains(job) {
                return;
            }
            let name = from_name.filter(|s| !s.is_empty()).unwrap_or(job);
            let prompt = self.tasks.get(name).cloned();
            self.spawn(job, name, prompt.as_deref(), out);
            if let Some(child) = self.children.get_mut(job) {
                child.tail.push_str(message);
                out.push((child.id.clone(), text_chunk(&child.id, message, v2)));
            }
            return;
        }

        let (header, body) = match message.split_once("\n\n") {
            Some((h, b)) => (h, b),
            None => (message, ""),
        };
        let Some(parsed) = parse_progress_header(header) else {
            return;
        };
        let effective_tool = parsed.tool.unwrap_or(parsed.label);
        if effective_tool != "task" {
            let status = if parsed.action.is_some() {
                "in_progress"
            } else if parsed.suffix.contains("completed") {
                "completed"
            } else {
                "failed"
            };
            out.push((
                self.session_id.clone(),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": format!("job/{}", parsed.job),
                    "title": parsed.label,
                    "status": status,
                    "content": [content_text_block(body)],
                }),
            ));
            return;
        }
        if self.finished.contains(parsed.job) {
            return;
        }
        let name = parsed.label.strip_prefix("task: ").unwrap_or(parsed.label);
        let prompt = self.tasks.get(name).cloned();
        self.spawn(parsed.job, name, prompt.as_deref(), out);
        if parsed.action.is_none() {
            let preview = extract_fenced_text_block(body).unwrap_or(body);
            let state = if parsed.suffix.contains("completed") {
                "completed"
            } else if parsed.suffix.contains("failed") {
                "failed"
            } else {
                "cancelled"
            };
            self.finish(parsed.job, state, preview, v2, out);
            return;
        }
        let note = body.strip_suffix(" (reported)").unwrap_or(body);
        if note == "cancelled" {
            self.finish(parsed.job, "cancelled", "", v2, out);
            return;
        }
        let Some((kind, detail)) = note.split_once(": ") else {
            return;
        };
        let Some(child) = self.children.get_mut(parsed.job) else {
            return;
        };
        match kind {
            "tool" => {
                child.sequence += 1;
                let call_id = format!("{}/{}", child.id, child.sequence);
                child
                    .tools
                    .entry(detail.to_owned())
                    .or_default()
                    .push_back(call_id.clone());
                out.push((
                    child.id.clone(),
                    json!({
                        "sessionUpdate": if v2 { "tool_call_update" } else { "tool_call" },
                        "toolCallId": call_id,
                        "name": detail,
                        "title": detail,
                        "status": "in_progress",
                    }),
                ));
            }
            "done" | "error" => {
                if let Some(queue) = child.tools.get_mut(detail)
                    && let Some(call_id) = queue.pop_front()
                {
                    let status = if kind == "done" { "completed" } else { "failed" };
                    out.push((
                        child.id.clone(),
                        json!({
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": call_id,
                            "status": status,
                        }),
                    ));
                }
            }
            "agent" => {
                out.push((child.id.clone(), text_chunk(&child.id, &format!("{detail}\n\n"), v2)));
            }
            _ => {}
        }
    }

    fn handle_swarm_status(&mut self, members: &[SwarmMemberStatus], v2: bool, out: &mut Vec<(String, Value)>) {
        for member in members {
            if member.report_back_to_session_id.as_deref() != Some(self.session_id.as_str()) {
                continue;
            }
            let job = member.session_id.as_str();
            let state = member.status.as_str();
            if !matches!(state, "running" | "queued") && !self.children.contains_key(job) {
                continue;
            }
            let label = member.friendly_name.as_deref().filter(|s| !s.is_empty()).unwrap_or(job);
            self.spawn(job, label, member.task_label.as_deref(), out);
            if let Some(tail) = member.output_tail.as_deref().filter(|s| !s.is_empty())
                && let Some(child) = self.children.get_mut(job)
                && tail != child.tail
            {
                let overlap = suffix_prefix_overlap(&child.tail, tail);
                child.tail = tail.to_owned();
                if overlap < tail.len() {
                    out.push((child.id.clone(), text_chunk(&child.id, &tail[overlap..], v2)));
                }
            }
            if matches!(state, "completed" | "failed" | "stopped" | "cancelled") {
                let mapped = if state == "stopped" { "cancelled" } else { state };
                self.finish(job, mapped, "", v2, out);
            }
        }
    }

    fn handle_side_pane_images(&mut self, images: &[RenderedImage], v2: bool, out: &mut Vec<(String, Value)>) {
        for item in images {
            if !matches!(item.source, RenderedImageSource::ToolResult { .. }) {
                continue;
            }
            if !matches!(
                item.media_type.as_str(),
                "image/png" | "image/jpeg" | "image/webp" | "image/gif"
            ) || item.data.len() > MAX_IMAGE_BASE64_LEN
            {
                continue;
            }
            if let Some(RenderedImageAnchor::ToolCall { id }) = &item.anchor
                && self.generators.contains(id)
            {
                self.images.insert(id.clone());
            }
            out.push((
                self.session_id.clone(),
                image_chunk(&self.session_id, &item.media_type, &item.data, v2),
            ));
        }
    }

    fn handle_batch_progress(&self, progress: &BatchProgress, out: &mut Vec<(String, Value)>) {
        let rows: Vec<String> = progress
            .subcalls
            .iter()
            .map(|row| {
                let state = match row.state {
                    BatchSubcallState::Running => "running",
                    BatchSubcallState::Succeeded => "succeeded",
                    BatchSubcallState::Failed => "failed",
                };
                format!("{state} · {}", row.tool_call.name)
            })
            .collect();
        out.push((
            self.session_id.clone(),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": progress.tool_call_id,
                "title": format!("Batch {}/{}", progress.completed, progress.total),
                "content": [content_text_block(&rows.join("\n"))],
            }),
        ));
    }

    fn handle_terminal_work(&self, work: &BackgroundWorkEvent, out: &mut Vec<(String, Value)>) {
        if work.state == "started" {
            let cmd = work.command.as_deref().unwrap_or(&work.task_id);
            out.push((
                self.session_id.clone(),
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": work.call_id,
                    "name": "bash",
                    "status": "in_progress",
                    "rawInput": {
                        "command": cmd,
                        "run_in_background": true,
                    },
                    "_meta": {
                        "terminal_info": {
                            "terminal_id": work.task_id,
                            "cwd": work.cwd,
                        }
                    }
                }),
            ));
            return;
        }
        let mut meta = json!({
            "terminal_exit": {
                "terminal_id": work.task_id,
                "exit_code": work.exit_code,
                "signal": work.signal,
            }
        });
        if let Some(encoded) = work.output.as_deref().filter(|s| !s.is_empty())
            && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(encoded)
        {
            let tail = String::from_utf8_lossy(&raw).into_owned();
            meta["terminal_output"] = json!({
                "terminal_id": work.task_id,
                "data": tail,
            });
        }
        let status = if work.state == "completed" {
            "completed"
        } else {
            "failed"
        };
        out.push((
            self.session_id.clone(),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": work.call_id,
                "_meta": meta,
                "status": status,
            }),
        ));
    }
}

struct ParsedProgress<'a> {
    action: Option<&'a str>,
    job: &'a str,
    label: &'a str,
    tool: Option<&'a str>,
    suffix: &'a str,
}

fn parse_progress_header(header: &str) -> Option<ParsedProgress<'_>> {
    let rest = header.strip_prefix("**Background task")?;
    let (action, rest) = if let Some(after) = rest.strip_prefix(" progress**") {
        (Some(" progress"), after)
    } else if let Some(after) = rest.strip_prefix(" stalled**") {
        (Some(" stalled"), after)
    } else {
        let after = rest.strip_prefix("**")?;
        (None, after)
    };
    let rest = rest.strip_prefix(" `")?;
    let (job, rest) = rest.split_once("` · `")?;
    if job.is_empty() || job.contains('`') {
        return None;
    }
    let (label, rest) = rest.split_once('`')?;
    if label.is_empty() {
        return None;
    }
    let (tool, suffix) = if let Some(after) = rest.strip_prefix(" (`") {
        let (tool, tail) = after.split_once("`)")?;
        if tool.is_empty() || tool.contains('`') {
            return None;
        }
        (Some(tool), tail)
    } else {
        (None, rest)
    };
    Some(ParsedProgress {
        action,
        job,
        label,
        tool,
        suffix,
    })
}

fn extract_fenced_text_block(body: &str) -> Option<&str> {
    let start = body.find("```text\n")? + "```text\n".len();
    let tail = &body[start..];
    let end = tail.find("\n```")?;
    Some(&tail[..end])
}

/// Largest byte length `n` on a UTF-8 char boundary such that `old` ends with
/// `new[..n]`.
fn suffix_prefix_overlap(old: &str, new: &str) -> usize {
    let max = old.len().min(new.len());
    for len in (1..=max).rev() {
        if new.is_char_boundary(len) && old.ends_with(&new[..len]) {
            return len;
        }
    }
    0
}

fn emit_generated_files(session_id: &str, output: &str, home: &Path, v2: bool, out: &mut Vec<(String, Value)>) {
    if !output.starts_with("Generated ") {
        return;
    }
    let dir = home.join("generated-images");
    if !matches!(fs::symlink_metadata(&dir), Ok(meta) if meta.is_dir()) {
        return;
    }
    let canon_dir = match fs::canonicalize(&dir) {
        Ok(path) => path,
        Err(_) => return,
    };
    for line in output.lines() {
        let Some((path_str, size, mime)) = parse_generated_image_line(line) else {
            continue;
        };
        if size == 0 || size > MAX_IMAGE_BYTES {
            continue;
        }
        let candidate = Path::new(path_str);
        if candidate.parent() != Some(dir.as_path()) && candidate.parent() != Some(canon_dir.as_path()) {
            continue;
        }
        let Some(file_name) = candidate.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_generated_image_filename(file_name) {
            continue;
        }
        let safe_path = canon_dir.join(file_name);
        if !matches!(fs::symlink_metadata(&safe_path), Ok(meta) if meta.is_file() && !horon_agent_platform::fs::is_path_link(&meta))
        {
            continue;
        }
        let file = match horon_agent_platform::fs::no_follow_open_options()
            .read(true)
            .open(&safe_path)
        {
            Ok(file) => file,
            Err(_) => continue,
        };
        let meta = match file.metadata() {
            Ok(meta) if meta.is_file() && meta.len() == size as u64 => meta,
            _ => continue,
        };
        if meta.len() as usize > MAX_IMAGE_BYTES {
            continue;
        }
        let mut bytes = Vec::with_capacity(size);
        if file.take(size as u64 + 1).read_to_end(&mut bytes).is_err() || bytes.len() != size {
            continue;
        }
        if !matches_image_magic(&bytes, mime) {
            continue;
        }
        out.push((
            session_id.to_owned(),
            image_chunk(session_id, mime, &base64_encode(&bytes), v2),
        ));
    }
}

fn parse_generated_image_line(line: &str) -> Option<(&str, usize, &str)> {
    let rest = line.strip_prefix("- `")?;
    let (path, rest) = rest.split_once("` (")?;
    let (size_str, rest) = rest.split_once(" bytes, ")?;
    let mime = rest.strip_suffix(')')?;
    if !matches!(mime, "image/png" | "image/jpeg" | "image/webp") {
        return None;
    }
    if size_str.is_empty() || size_str.len() > 9 || !size_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let size = match size_str.parse::<usize>() {
        Ok(size) => size,
        Err(_) => return None,
    };
    Some((path, size, mime))
}

fn is_generated_image_filename(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("image-") else {
        return false;
    };
    let Some((digits_part, ext)) = rest.rsplit_once('.') else {
        return false;
    };
    if !matches!(ext, "png" | "jpg" | "jpeg" | "webp") {
        return false;
    }
    let mut parts = digits_part.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(second) => !second.is_empty() && second.bytes().all(|b| b.is_ascii_digit()) && parts.next().is_none(),
    }
}

fn matches_image_magic(bytes: &[u8], mime: &str) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

fn text_chunk(target_session_id: &str, text: &str, v2: bool) -> Value {
    let mut chunk = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": text },
    });
    if v2 && let Some(obj) = chunk.as_object_mut() {
        obj.insert(
            "messageId".to_owned(),
            Value::String(format!("{target_session_id}:msg")),
        );
    }
    chunk
}

fn image_chunk(target_session_id: &str, mime: &str, data: &str, v2: bool) -> Value {
    let mut chunk = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "image", "mimeType": mime, "data": data },
    });
    if v2 && let Some(obj) = chunk.as_object_mut() {
        obj.insert(
            "messageId".to_owned(),
            Value::String(format!("{target_session_id}:img")),
        );
    }
    chunk
}

fn content_text_block(text: &str) -> Value {
    json!({
        "type": "content",
        "content": { "type": "text", "text": text },
    })
}
