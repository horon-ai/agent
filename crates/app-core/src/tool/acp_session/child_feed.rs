//! What the editor behind a session sees of the agents that session started.
//!
//! A child's own events never reach its parent's connection. [`ChildFeed`]
//! observes them where the child runs and sends the presentable part to the ACP
//! connection that asked for it at `subscribe`: finished lines of the answer
//! ([`Detail::Text`]), and with [`Detail::Tools`] also each tool call with its
//! input and result, and how the child ended.
//!
//! Both travel as `notification` events from `background_task`, whose `tldr`
//! names the child: scope [`TEXT_SCOPE`] carries text, scope [`EVENT_SCOPE`] one
//! JSON object. Everything is redacted and bounded before it leaves the daemon.

use super::{self as acp_session, Detail};
use crate::message::redact_secrets;
use crate::protocol::{NotificationType, ServerEvent};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

const TEXT_SCOPE: &str = "task_transcript";
const EVENT_SCOPE: &str = "task_event";
/// Characters of a tool input that are sent, over all its strings.
const INPUT_CHARS: usize = 8 * 1024;
/// Characters of a tool result or a final answer that are sent.
const OUTPUT_CHARS: usize = 16 * 1024;
/// Streamed input beyond this is not kept: no part of it could be parsed.
const INPUT_BUFFER_BYTES: usize = 1024 * 1024;

/// The attachment that watches a session's children. Bound to one attachment,
/// so an editor that subscribes later is never sent a child it did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Watcher {
    session: String,
    token: u64,
    detail: Detail,
}

/// Swarm workers by session id, with the attachment that watches them, so what
/// a worker starts reaches the same editor.
fn workers() -> MutexGuard<'static, HashMap<String, Watcher>> {
    static WORKERS: OnceLock<Mutex<HashMap<String, Watcher>>> = OnceLock::new();
    WORKERS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Who watches the children `parent` starts now.
pub(crate) fn watcher(parent: &str) -> Option<Watcher> {
    if crate::tool::session_is_memory_only(parent) {
        return None;
    }
    if let Some((token, detail)) = acp_session::child_detail(parent) {
        return Some(Watcher {
            session: parent.to_owned(),
            token,
            detail,
        });
    }
    workers().get(parent).cloned()
}

#[derive(Debug)]
pub(crate) struct ChildFeed {
    watcher: Watcher,
    /// The id the editor knows the child by.
    job: String,
    name: String,
    /// Whether the final answer is structured data, not text to stream.
    structured: bool,
    /// Text after the last line end. Held back, so a credential split across
    /// deltas cannot get past redaction.
    pending: String,
    /// Buffered JSON deltas per tool call id; `None` marks a call that
    /// exceeded [`INPUT_BUFFER_BYTES`] so later chunks are not spliced in.
    inputs: HashMap<String, Option<String>>,
    current_input: Option<String>,
    worker: bool,
}

impl ChildFeed {
    pub(crate) fn for_task(watcher: Watcher, job: &str, name: &str, structured: bool) -> Self {
        Self {
            watcher,
            job: job.to_owned(),
            name: name.to_owned(),
            structured,
            pending: String::new(),
            inputs: HashMap::new(),
            current_input: None,
            worker: false,
        }
    }

    /// The feed of swarm worker `session_id`, whose start and end the swarm
    /// status already reports. `None` unless the editor asked for tool calls:
    /// the status carries a text tail for everyone else.
    pub(crate) fn for_worker(session_id: &str, parent: &str, name: &str) -> Option<Self> {
        let watcher = watcher(parent).filter(|watcher| watcher.detail == Detail::Tools)?;
        workers().insert(session_id.to_owned(), watcher.clone());
        let mut feed = Self::for_task(watcher, session_id, name, false);
        feed.worker = true;
        Some(feed)
    }

    pub(crate) fn started(&self, prompt: &str, background: bool) {
        self.event(|| {
            json!({
                "kind": "started",
                "prompt": presentable_text(prompt, OUTPUT_CHARS),
                "background": background,
            })
        });
    }

    pub(crate) fn ended(&self, state: &str, result: &str) {
        self.event(|| {
            json!({
                "kind": "ended",
                "state": state,
                "result": presentable_text(result, OUTPUT_CHARS),
            })
        });
    }

    pub(crate) fn observe(&mut self, event: &ServerEvent) {
        match event {
            ServerEvent::TextDelta { text } if !self.structured => {
                self.pending.push_str(text);
                if let Some(last) = text.rfind('\n') {
                    self.send_text(self.pending.len() - text.len() + last + 1);
                }
            }
            ServerEvent::TextDone => self.send_text(self.pending.len()),
            ServerEvent::RetryRollback { .. } => {
                self.pending.clear();
                self.inputs.clear();
                self.current_input = None;
            }
            ServerEvent::ToolStart { id, .. } => {
                self.send_text(self.pending.len());
                self.current_input = Some(id.clone());
            }
            ServerEvent::ToolInput { id, delta } if self.watcher.detail == Detail::Tools => {
                if let Some(id) = id.as_ref().or(self.current_input.as_ref()) {
                    let entry = self.inputs.entry(id.clone()).or_insert_with(|| Some(String::new()));
                    if let Some(input) = entry {
                        if input.len() + delta.len() <= INPUT_BUFFER_BYTES {
                            input.push_str(delta);
                        } else {
                            *entry = None;
                        }
                    }
                }
            }
            ServerEvent::ToolExec { id, name } => {
                let input = self.take_input(id);
                self.event(|| json!({"kind": "tool", "id": id, "name": name, "input": input}));
            }
            ServerEvent::ToolDone {
                id,
                name,
                output,
                error,
                ..
            } => {
                // Present only when the call was refused before it ran.
                let input = self.take_input(id);
                self.event(|| {
                    json!({
                        "kind": "tool_done",
                        "id": id,
                        "name": name,
                        "input": input,
                        "output": presentable_text(output, OUTPUT_CHARS),
                        "failed": error.is_some(),
                    })
                });
            }
            _ => {}
        }
    }

    /// Send what is left of the answer when a turn is over.
    pub(crate) fn flush(&mut self) {
        self.send_text(self.pending.len());
        self.inputs.clear();
        self.current_input = None;
    }

    fn take_input(&mut self, id: &str) -> Value {
        let mut input = match self.inputs.remove(id).flatten() {
            Some(input) => serde_json::from_str(&input).unwrap_or(Value::Null),
            None => return Value::Null,
        };
        bound(&mut input, &mut { INPUT_CHARS });
        input
    }

    fn send_text(&mut self, end: usize) {
        if end > 0 {
            let message = redact_secrets(&self.pending[..end]);
            self.pending.drain(..end);
            self.send(TEXT_SCOPE, message);
        }
    }

    fn event(&self, event: impl FnOnce() -> Value) {
        if self.watcher.detail == Detail::Tools {
            self.send(EVENT_SCOPE, event().to_string());
        }
    }

    /// Losing the editor ends only the live view, never the child.
    fn send(&self, scope: &str, message: String) {
        let Some(sender) = acp_session::sender_for_token(&self.watcher.session, self.watcher.token) else {
            return;
        };
        let sent = sender.send(ServerEvent::Notification {
            from_session: "background_task".into(),
            from_name: Some(self.name.clone()),
            notification_type: NotificationType::Message {
                scope: Some(scope.into()),
                tldr: Some(self.job.clone()),
            },
            message,
        });
        if sent.is_err() {
            crate::logging::debug(&format!("the editor watching {} has gone", self.job));
        }
    }
}

impl Drop for ChildFeed {
    fn drop(&mut self) {
        if self.worker {
            workers().remove(&self.job);
        }
    }
}

fn presentable_text(text: &str, limit: usize) -> String {
    let mut text = redact_secrets(text);
    if let Some((end, _)) = text.char_indices().nth(limit) {
        text.truncate(end);
        text.push('…');
    }
    text
}

/// Redact every string of a tool input and cut them once `left` runs out.
fn bound(value: &mut Value, left: &mut usize) {
    match value {
        Value::String(text) => {
            *text = presentable_text(text, *left);
            *left = left.saturating_sub(text.chars().count());
        }
        Value::Array(items) => {
            items.retain_mut(|item| {
                let keep = *left > 0;
                *left = left.saturating_sub(1);
                if keep {
                    bound(item, left);
                }
                keep
            });
        }
        Value::Object(fields) => fields.values_mut().for_each(|field| bound(field, left)),
        _ => {}
    }
}

#[cfg(test)]
#[path = "child_feed_tests.rs"]
mod tests;
