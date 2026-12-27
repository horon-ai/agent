//! Maps daemon events onto the host's stream frames.
//!
//! The host's order for one step is fixed: `turn_start`, the assistant
//! `message_start`, its content updates, its `message_end`, the tool executions
//! with their result messages, then `turn_end`. The daemon streams a tool call's
//! arguments *before* the response ends, and its output usually after it, so
//! executions are held back until the assistant message closes and the step stays
//! open until every call has its result. The daemon also reports a response's
//! token usage right after its end, so `message_end` waits for that usage. Those
//! are the only reorderings here, and they exist to keep the host's step boundary
//! intact.

use crate::protocol::{ServerEvent, TurnStopReason};
use serde_json::{Value, json};
use std::collections::HashSet;

use super::frame::{self, AssistantParts};

#[derive(Debug)]
enum Block {
    Thinking(String),
    Text(String),
    ToolCall {
        id: String,
        name: String,
        args: String,
    },
    A2ui {
        tool_call_id: String,
        envelopes: Vec<(u32, Value)>,
        fallback_text: Option<String>,
    },
}

/// Result text for a call the turn ended before the daemon reported it.
const UNFINISHED_TOOL: &str = "The turn ended before this tool call finished.";

/// A tool call whose end the host has not been told yet.
#[derive(Debug)]
struct Execution {
    tool_call_id: String,
    tool_name: String,
    args: Value,
    /// Output produced before `tool_execution_start` could be written.
    updates: Vec<String>,
    result: Option<(String, bool)>,
    started: bool,
}

/// A step whose assistant message is closed and whose tool calls still run.
struct Step {
    /// Where the step's assistant message is in [`Turn::messages`].
    message_index: usize,
    tool_results: Vec<Value>,
}

struct Assistant {
    message_id: String,
    timestamp: i64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read: u64,
    cache_write: u64,
}

impl Assistant {
    fn usage(&self) -> Value {
        frame::usage(self.input_tokens, self.output_tokens, self.cache_read, self.cache_write)
    }
}

/// The daemon's `MessageEnd`, held until the message is reported.
struct EndedMessage {
    stop_reason: Option<String>,
}

/// Per-turn state: the assistant message being built, the executions waiting to
/// be reported, and the message ids the host sees.
pub(super) struct Turn {
    provider: String,
    model: String,
    message_seq: u64,
    a2ui_enabled: bool,
    assistant: Option<Assistant>,
    /// The daemon ended the open message with this stop reason; `message_end`
    /// waits for the usage that follows.
    ended: Option<EndedMessage>,
    blocks: Vec<Block>,
    started_blocks: HashSet<usize>,
    executions: Vec<Execution>,
    step: Option<Step>,
    /// Calls whose result the host already has, so a repeated `tool_done` is
    /// not reported as a second execution.
    settled_calls: HashSet<String>,
    agent_started: bool,
    turn_open: bool,
    /// A cancel stopped this turn.
    interrupted: bool,
    /// An error stopped this turn.
    failed: bool,
    /// The host already has the reason this turn stopped early.
    stop_reported: bool,
    messages: Vec<Value>,
}

impl Turn {
    pub(super) fn new(provider: String, model: String, message_seq: u64, a2ui_enabled: bool) -> Self {
        Self {
            provider,
            model,
            message_seq,
            a2ui_enabled,
            assistant: None,
            ended: None,
            blocks: Vec::new(),
            started_blocks: HashSet::new(),
            executions: Vec::new(),
            step: None,
            settled_calls: HashSet::new(),
            agent_started: false,
            turn_open: false,
            interrupted: false,
            failed: false,
            stop_reported: false,
            messages: Vec::new(),
        }
    }

    pub(super) fn set_a2ui_enabled(&mut self, enabled: bool) {
        self.a2ui_enabled = enabled;
    }

    pub(super) fn messages(&self) -> &[Value] {
        &self.messages
    }

    /// The last message id handed out, so the next turn keeps counting up.
    pub(super) fn message_seq(&self) -> u64 {
        self.message_seq
    }

    /// Record the prompt as the host's user message and announce the run.
    pub(super) fn begin(&mut self, prompt: &str) -> Vec<Value> {
        let mut frames = Vec::new();
        if !self.agent_started {
            frames.push(json!({"type": "agent_start"}));
            self.agent_started = true;
        }
        let user = frame::user_message(prompt, frame::now_ms());
        self.messages.push(user.clone());
        let id = self.next_message_id();
        frames.push(frame::message_start(&user, &id));
        frames.push(frame::message_end(&user, &id));
        frames.push(json!({"type": "turn_start"}));
        self.turn_open = true;
        frames
    }

    /// Frames for one daemon event. An event this mode does not forward yields
    /// nothing.
    pub(super) fn event(&mut self, event: ServerEvent) -> Vec<Value> {
        match event {
            ServerEvent::ReasoningDelta { text } => self.thinking_delta(text),
            ServerEvent::ReasoningDone { .. } => self.thinking_end(),
            ServerEvent::TextDelta { text } => self.text_delta(text),
            ServerEvent::TextDone => self.text_end(),
            // A rewrite of text already streamed. The host has no frame that
            // retracts output, so only the buffer that later frames carry
            // follows the daemon.
            ServerEvent::TextReplace { text } => {
                self.replace_text(&text);
                Vec::new()
            }
            ServerEvent::TextSuffixReplace { old_text, new_text } => {
                self.replace_text_suffix(&old_text, &new_text);
                Vec::new()
            }
            ServerEvent::ToolStart { id, name } => self.tool_start(id, name),
            ServerEvent::ToolInput { id, delta } => self.tool_input(id, delta),
            ServerEvent::ToolExec { id, .. } => self.tool_exec(&id),
            ServerEvent::ToolOutputDelta { id, data } => self.tool_output_delta(&id, &data),
            ServerEvent::ToolDone {
                id,
                name,
                output,
                error,
                verdict,
            } => self.tool_done(
                id,
                name,
                output,
                error.is_some() || verdict.is_some_and(crate::tool::ToolVerdict::is_failure),
            ),
            ServerEvent::TokenUsage {
                input,
                output,
                cache_read_input,
                cache_creation_input,
            } => {
                if let Some(assistant) = self.assistant.as_mut() {
                    assistant.input_tokens = input;
                    assistant.output_tokens = output;
                    assistant.cache_read = cache_read_input.unwrap_or(0);
                    assistant.cache_write = cache_creation_input.unwrap_or(0);
                }
                self.flush_message()
            }
            ServerEvent::MessageEnd { stop_reason } => {
                self.ended = self.assistant.is_some().then_some(EndedMessage { stop_reason });
                Vec::new()
            }
            // The daemon drops the partial response and streams it again from
            // the start. The host has no frame that retracts output, so only
            // the buffers that later frames carry are cleared.
            ServerEvent::RetryRollback { .. } => {
                self.ended = None;
                if self.assistant.is_some() {
                    self.blocks.clear();
                    self.started_blocks.clear();
                    self.executions.clear();
                }
                Vec::new()
            }
            ServerEvent::A2uiEnvelope {
                session_id,
                tool_call_id,
                sequence,
                envelope,
                fallback_text,
            } => self.a2ui_envelope(session_id, tool_call_id, sequence, envelope, fallback_text),
            ServerEvent::SessionRenamed { session_id, title, .. } => vec![json!({
                "type": "session_info_update",
                "sessionId": session_id,
                "title": title,
            })],
            ServerEvent::ModelChanged {
                model,
                provider_name,
                error: None,
                ..
            } => {
                self.model = model;
                if let Some(provider) = provider_name {
                    self.provider = provider;
                }
                vec![json!({"type": "model_changed"})]
            }
            ServerEvent::ReasoningEffortChanged { effort, .. } => vec![json!({
                "type": "thinking_level_changed",
                "thinkingLevel": effort,
            })],
            ServerEvent::ProviderGuardrail { stop_reason, message } => vec![frame::notice(
                "warning",
                &match stop_reason {
                    Some(reason) => format!("{message} ({reason})"),
                    None => message,
                },
            )],
            ServerEvent::Compaction { .. } => vec![frame::notice("info", "context compacted")],
            // A cancel is reported by the prompt's `aborted` status. The live
            // daemon may deliver `Interrupted` directly before `TurnStopped`.
            ServerEvent::Interrupted
            | ServerEvent::TurnStopped {
                reason: TurnStopReason::Interrupted,
                ..
            } => {
                self.interrupted = true;
                Vec::new()
            }
            ServerEvent::TurnStopped { reason, message, .. } => match reason {
                TurnStopReason::ProviderGuardrail | TurnStopReason::LimitReached => {
                    self.stop_notice("warning", &message)
                }
                _ => self.stop_notice("error", &message),
            },
            ServerEvent::Error { message, .. } => self.stop_notice("error", &message),
            _ => Vec::new(),
        }
    }

    /// Close whatever is open and end the run.
    pub(super) fn finish(&mut self) -> Vec<Value> {
        let mut frames = self.close_message();
        frames.extend(self.report_executions(true));
        frames.push(json!({
            "type": "agent_end",
            "messages": self.messages,
            "isTerminal": true,
        }));
        frames
    }

    /// Whether a cancel stopped this turn.
    pub(super) fn interrupted(&self) -> bool {
        self.interrupted
    }

    /// Why the turn stopped early, once: the daemon names a failure in its
    /// `TurnStopped` and again in the terminal `Error`, and what a cancelled
    /// turn reports on its way out is not a failure.
    fn stop_notice(&mut self, level: &str, message: &str) -> Vec<Value> {
        if self.interrupted || std::mem::replace(&mut self.stop_reported, true) {
            return Vec::new();
        }
        self.failed = level == "error";
        vec![frame::notice(level, message)]
    }

    fn next_message_id(&mut self) -> String {
        self.message_seq += 1;
        format!("msg-{}", self.message_seq)
    }

    /// Open the assistant message for this step, if it is not open yet. A step
    /// that starts after a tool round opens a new `turn_start` first.
    fn ensure_open(&mut self) -> Vec<Value> {
        let mut frames = self.flush_message();
        if self.assistant.is_some() {
            return frames;
        }
        frames.extend(self.report_executions(true));
        if !self.turn_open {
            frames.push(json!({"type": "turn_start"}));
            self.turn_open = true;
        }
        self.blocks.clear();
        self.started_blocks.clear();
        let message_id = self.next_message_id();
        self.assistant = Some(Assistant {
            message_id: message_id.clone(),
            timestamp: frame::now_ms(),
            input_tokens: 0,
            output_tokens: 0,
            cache_read: 0,
            cache_write: 0,
        });
        let partial = self.partial();
        frames.push(frame::message_start(&partial, &message_id));
        frames
    }

    fn partial(&self) -> Value {
        let blocks: Vec<Value> = self.blocks.iter().map(block_json).collect();
        let (timestamp, usage) = match self.assistant.as_ref() {
            Some(assistant) => (assistant.timestamp, assistant.usage()),
            None => (frame::now_ms(), frame::usage(0, 0, 0, 0)),
        };
        frame::assistant_message(AssistantParts {
            content: &blocks,
            provider: &self.provider,
            model: &self.model,
            usage,
            stop_reason: None,
            timestamp,
            response_id: None,
            duration_ms: None,
            ttft_ms: None,
        })
    }

    fn message_id(&self) -> String {
        match self.assistant.as_ref() {
            Some(assistant) => assistant.message_id.clone(),
            None => String::new(),
        }
    }

    fn update(&self, event: Value) -> Vec<Value> {
        vec![frame::message_update(&self.partial(), &self.message_id(), event)]
    }

    fn thinking_index(&mut self) -> usize {
        match self.blocks.iter().position(|block| matches!(block, Block::Thinking(_))) {
            Some(index) => index,
            None => {
                self.blocks.push(Block::Thinking(String::new()));
                self.blocks.len() - 1
            }
        }
    }

    fn text_index(&mut self) -> usize {
        if matches!(self.blocks.last(), Some(Block::Text(_))) {
            return self.blocks.len() - 1;
        }
        self.blocks.push(Block::Text(String::new()));
        self.blocks.len() - 1
    }

    fn thinking_delta(&mut self, text: String) -> Vec<Value> {
        let mut frames = self.ensure_open();
        let index = self.thinking_index();
        if let Some(Block::Thinking(buffer)) = self.blocks.get_mut(index) {
            buffer.push_str(&text);
        }
        if self.started_blocks.insert(index) {
            frames.extend(self.update(json!({
                "type": "thinking_start",
                "contentIndex": index,
                "partial": self.partial(),
            })));
        }
        frames.extend(self.update(json!({
            "type": "thinking_delta",
            "contentIndex": index,
            "delta": text,
            "partial": self.partial(),
        })));
        frames
    }

    fn thinking_end(&mut self) -> Vec<Value> {
        if self.assistant.is_none() {
            return Vec::new();
        }
        let Some(index) = self.blocks.iter().position(|block| matches!(block, Block::Thinking(_))) else {
            return Vec::new();
        };
        let content = match self.blocks.get(index) {
            Some(Block::Thinking(text)) => text.clone(),
            _ => String::new(),
        };
        self.update(json!({
            "type": "thinking_end",
            "contentIndex": index,
            "content": content,
            "partial": self.partial(),
        }))
    }

    fn text_delta(&mut self, text: String) -> Vec<Value> {
        let mut frames = self.ensure_open();
        let index = self.text_index();
        if let Some(Block::Text(buffer)) = self.blocks.get_mut(index) {
            buffer.push_str(&text);
        }
        if self.started_blocks.insert(index) {
            frames.extend(self.update(json!({
                "type": "text_start",
                "contentIndex": index,
                "partial": self.partial(),
            })));
        }
        frames.extend(self.update(json!({
            "type": "text_delta",
            "contentIndex": index,
            "delta": text,
            "partial": self.partial(),
        })));
        frames
    }

    fn text_end(&mut self) -> Vec<Value> {
        if self.assistant.is_none() {
            return Vec::new();
        }
        let Some(index) = self.blocks.iter().rposition(|block| matches!(block, Block::Text(_))) else {
            return Vec::new();
        };
        let content = match self.blocks.get(index) {
            Some(Block::Text(text)) => text.clone(),
            _ => String::new(),
        };
        self.update(json!({
            "type": "text_end",
            "contentIndex": index,
            "content": content,
            "partial": self.partial(),
        }))
    }

    fn tool_start(&mut self, id: String, name: String) -> Vec<Value> {
        let mut frames = self.ensure_open();
        self.blocks.push(Block::ToolCall {
            id: id.clone(),
            name: name.clone(),
            args: String::new(),
        });
        let index = self.blocks.len() - 1;
        self.started_blocks.insert(index);
        self.settled_calls.remove(&id);
        self.executions.push(Execution {
            tool_call_id: id,
            tool_name: name,
            args: Value::Null,
            updates: Vec::new(),
            result: None,
            started: false,
        });
        frames.extend(self.update(json!({
            "type": "toolcall_start",
            "contentIndex": index,
            "partial": self.partial(),
        })));
        frames
    }

    fn tool_input(&mut self, id: Option<String>, delta: String) -> Vec<Value> {
        if self.assistant.is_none() {
            return Vec::new();
        }
        let Some(target) = id.or_else(|| self.current_tool_id()) else {
            return Vec::new();
        };
        let Some(index) = self.tool_block_index(&target) else {
            return Vec::new();
        };
        if let Some(Block::ToolCall { args, .. }) = self.blocks.get_mut(index) {
            args.push_str(&delta);
        }
        self.update(json!({
            "type": "toolcall_delta",
            "contentIndex": index,
            "delta": delta,
            "partial": self.partial(),
        }))
    }

    fn tool_exec(&mut self, id: &str) -> Vec<Value> {
        if self.assistant.is_none() {
            return Vec::new();
        }
        let Some(index) = self.tool_block_index(id) else {
            return Vec::new();
        };
        let (name, arguments) = match self.blocks.get(index) {
            Some(Block::ToolCall { name, args, .. }) => (name.clone(), parse_arguments(args)),
            _ => return Vec::new(),
        };
        if let Some(execution) = self
            .executions
            .iter_mut()
            .find(|execution| execution.tool_call_id == id)
        {
            execution.args = arguments.clone();
        }
        self.update(json!({
            "type": "toolcall_end",
            "contentIndex": index,
            "toolCall": frame::tool_call_block(id, &name, arguments),
            "partial": self.partial(),
        }))
    }

    /// Output a running tool produced while it is still running. The host sees
    /// it as a `tool_execution_update` once the call's execution has started.
    fn tool_output_delta(&mut self, id: &str, data: &str) -> Vec<Value> {
        let mut frames = self.flush_message();
        let Some(execution) = self
            .executions
            .iter_mut()
            .find(|execution| execution.tool_call_id == id)
        else {
            return frames;
        };
        let text = decode_base64(data);
        if execution.started {
            frames.push(execution.update_frame(&text));
        } else {
            execution.updates.push(text);
        }
        frames
    }

    fn tool_done(&mut self, id: String, name: String, output: String, is_error: bool) -> Vec<Value> {
        let mut frames = self.flush_message();
        let result = Some((output, is_error));
        if let Some(execution) = self
            .executions
            .iter_mut()
            .find(|execution| execution.tool_call_id == id)
        {
            execution.result = result;
        } else if !self.settled_calls.contains(&id) {
            // A result for a call this turn never streamed (a tool the daemon
            // ran on its own) is reported on its own, after the current message.
            self.executions.push(Execution {
                tool_call_id: id,
                tool_name: name,
                args: Value::Null,
                updates: Vec::new(),
                result,
                started: false,
            });
        }
        frames.extend(self.report_executions(false));
        frames
    }

    fn replace_text(&mut self, text: &str) {
        if let Some(index) = self.blocks.iter().rposition(|block| matches!(block, Block::Text(_)))
            && let Some(Block::Text(buffer)) = self.blocks.get_mut(index)
        {
            buffer.clear();
            buffer.push_str(text);
        }
    }

    fn replace_text_suffix(&mut self, old_text: &str, new_text: &str) {
        if let Some(index) = self.blocks.iter().rposition(|block| matches!(block, Block::Text(_)))
            && let Some(Block::Text(buffer)) = self.blocks.get_mut(index)
            && let Some(stripped) = buffer.strip_suffix(old_text)
        {
            let mut replaced = stripped.to_string();
            replaced.push_str(new_text);
            *buffer = replaced;
        }
    }

    /// Whether `message_end` waits for the usage of a response that has ended.
    pub(super) fn awaits_usage(&self) -> bool {
        self.ended.is_some()
    }

    /// Report the message the daemon has already ended, if there is one.
    pub(super) fn flush_message(&mut self) -> Vec<Value> {
        if self.ended.is_none() {
            return Vec::new();
        }
        self.close_message()
    }

    /// Close the assistant message with `message_end` and start its tool calls.
    fn close_message(&mut self) -> Vec<Value> {
        let stop_reason = self.ended.take().and_then(|ended| ended.stop_reason);
        let Some(assistant) = self.assistant.take() else {
            return Vec::new();
        };
        for execution in &mut self.executions {
            if execution.args.is_null()
                && let Some(args) = self.blocks.iter().find_map(|block| match block {
                    Block::ToolCall { id, args, .. } if *id == execution.tool_call_id => Some(args),
                    _ => None,
                })
            {
                execution.args = parse_arguments(args);
            }
        }
        for block in &mut self.blocks {
            if let Block::A2ui {
                tool_call_id,
                fallback_text,
                ..
            } = block
                && fallback_text.as_deref().is_none_or(|text| text.trim().is_empty())
                && let Some(arg_fallback) = self
                    .executions
                    .iter()
                    .find(|execution| execution.tool_call_id == *tool_call_id)
                    .and_then(|execution| execution.args.get("fallback_text").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            {
                *fallback_text = Some(arg_fallback.to_string());
            }
        }
        let blocks: Vec<Value> = self.blocks.iter().map(block_json).collect();
        let has_tool_call = blocks
            .iter()
            .any(|block| block.get("type").and_then(Value::as_str) == Some("toolCall"));
        let stop_reason = stop_reason
            .as_deref()
            .unwrap_or(match (self.interrupted, self.failed, has_tool_call) {
                (true, _, _) => "aborted",
                (_, true, _) => "error",
                (_, _, true) => "toolUse",
                _ => "stop",
            });
        let message = frame::assistant_message(AssistantParts {
            content: &blocks,
            provider: &self.provider,
            model: &self.model,
            usage: assistant.usage(),
            stop_reason: Some(stop_reason),
            timestamp: assistant.timestamp,
            response_id: None,
            duration_ms: None,
            ttft_ms: None,
        });
        let mut frames = vec![frame::message_end(&message, &assistant.message_id)];
        self.step = Some(Step {
            message_index: self.messages.len(),
            tool_results: Vec::new(),
        });
        self.messages.push(message);
        self.blocks.clear();
        self.started_blocks.clear();
        frames.extend(self.report_executions(false));
        frames
    }

    /// Start the closed step's tool calls and end each one whose result is in;
    /// `turn_end` follows the last of them. With `end_unfinished` the calls that
    /// never got a result end as errors, so the step closes now.
    fn report_executions(&mut self, end_unfinished: bool) -> Vec<Value> {
        let Some(mut step) = self.step.take() else {
            return Vec::new();
        };
        let mut frames = Vec::new();
        let mut running = Vec::new();
        for mut execution in std::mem::take(&mut self.executions) {
            if !execution.started {
                execution.started = true;
                frames.push(json!({
                    "type": "tool_execution_start",
                    "toolCallId": execution.tool_call_id,
                    "toolName": execution.tool_name,
                    "args": execution.args,
                }));
                for update in std::mem::take(&mut execution.updates) {
                    frames.push(execution.update_frame(&update));
                }
            }
            let (output, is_error) = match execution.result.take() {
                Some(result) => result,
                None if end_unfinished => (UNFINISHED_TOOL.to_string(), true),
                None => {
                    running.push(execution);
                    continue;
                }
            };
            frames.push(json!({
                "type": "tool_execution_end",
                "toolCallId": execution.tool_call_id,
                "toolName": execution.tool_name,
                "result": {"content": [frame::text_block(&output)], "details": {}},
                "isError": is_error,
            }));
            let result_message =
                frame::tool_result_message(&execution.tool_call_id, &execution.tool_name, &output, frame::now_ms());
            let result_id = self.next_message_id();
            frames.push(frame::message_start(&result_message, &result_id));
            frames.push(frame::message_end(&result_message, &result_id));
            self.messages.push(result_message.clone());
            step.tool_results.push(result_message);
            self.settled_calls.insert(execution.tool_call_id);
        }
        self.executions = running;
        if !self.executions.is_empty() {
            self.step = Some(step);
            return frames;
        }
        frames.push(json!({
            "type": "turn_end",
            "message": self.messages.get(step.message_index),
            "toolResults": step.tool_results,
        }));
        self.turn_open = false;
        frames
    }

    fn a2ui_envelope(
        &mut self,
        session_id: String,
        tool_call_id: String,
        sequence: u32,
        envelope: Value,
        fallback_text: Option<String>,
    ) -> Vec<Value> {
        if !self.a2ui_enabled {
            return Vec::new();
        }
        let update = frame::a2ui_update(
            &session_id,
            &tool_call_id,
            sequence,
            &envelope,
            fallback_text.as_deref(),
        );
        if self.assistant.is_some() {
            self.push_a2ui_block(&tool_call_id, sequence, envelope, fallback_text);
            return vec![update];
        }
        if append_a2ui_to_last_assistant_message(
            &mut self.messages,
            &tool_call_id,
            sequence,
            &envelope,
            fallback_text.as_deref(),
        ) {
            return vec![update];
        }
        let mut frames = self.ensure_open();
        self.push_a2ui_block(&tool_call_id, sequence, envelope, fallback_text);
        frames.push(update);
        frames
    }

    fn push_a2ui_block(&mut self, tool_call_id: &str, sequence: u32, envelope: Value, fallback_text: Option<String>) {
        for block in &mut self.blocks {
            if let Block::A2ui {
                tool_call_id: existing_id,
                envelopes,
                fallback_text: existing_fallback,
            } = block
                && existing_id == tool_call_id
            {
                upsert_ordered_envelope(envelopes, sequence, envelope);
                if existing_fallback.is_none()
                    && let Some(text) = fallback_text.filter(|t| !t.trim().is_empty())
                {
                    *existing_fallback = Some(text);
                }
                return;
            }
        }
        let clean_fallback = fallback_text.filter(|t| !t.trim().is_empty());
        self.blocks.push(Block::A2ui {
            tool_call_id: tool_call_id.to_string(),
            envelopes: vec![(sequence, envelope)],
            fallback_text: clean_fallback,
        });
    }

    fn current_tool_id(&self) -> Option<String> {
        self.blocks.iter().rev().find_map(|block| match block {
            Block::ToolCall { id, .. } => Some(id.clone()),
            _ => None,
        })
    }

    fn tool_block_index(&self, id: &str) -> Option<usize> {
        self.blocks.iter().position(|block| match block {
            Block::ToolCall { id: block_id, .. } => block_id == id,
            _ => false,
        })
    }
}

impl Execution {
    fn update_frame(&self, text: &str) -> Value {
        json!({
            "type": "tool_execution_update",
            "toolCallId": self.tool_call_id,
            "toolName": self.tool_name,
            "args": self.args,
            "partialResult": {"content": [frame::text_block(text)], "details": {}},
        })
    }
}

fn block_json(block: &Block) -> Value {
    match block {
        Block::Thinking(text) => frame::thinking_block(text),
        Block::Text(text) => frame::text_block(text),
        Block::ToolCall { id, name, args } => frame::tool_call_block(id, name, parse_arguments(args)),
        Block::A2ui {
            envelopes,
            fallback_text,
            ..
        } => {
            let ordered: Vec<Value> = envelopes.iter().map(|(_, env)| env.clone()).collect();
            frame::a2ui_block(&ordered, fallback_text.as_deref())
        }
    }
}

fn upsert_ordered_envelope(envelopes: &mut Vec<(u32, Value)>, sequence: u32, envelope: Value) {
    if let Some((_, slot)) = envelopes.iter_mut().find(|(seq, _)| *seq == sequence) {
        *slot = envelope;
        return;
    }
    envelopes.push((sequence, envelope));
    envelopes.sort_by_key(|(seq, _)| *seq);
}

fn append_a2ui_to_last_assistant_message(
    messages: &mut [Value],
    tool_call_id: &str,
    _sequence: u32,
    envelope: &Value,
    fallback_text: Option<&str>,
) -> bool {
    let Some(assistant) = messages.iter_mut().rev().find(|msg| {
        msg.get("role").and_then(Value::as_str) == Some("assistant")
            && msg.get("content").and_then(Value::as_array).is_some_and(|content| {
                content.iter().any(|block| {
                    block.get("type").and_then(Value::as_str) == Some("toolCall")
                        && block.get("id").and_then(Value::as_str) == Some(tool_call_id)
                })
            })
    }) else {
        return false;
    };
    let Some(content) = assistant.get_mut("content").and_then(Value::as_array_mut) else {
        return false;
    };
    if let Some(a2ui) = content
        .iter_mut()
        .find(|block| block.get("type").and_then(Value::as_str) == Some("a2ui"))
    {
        if let Some(arr) = a2ui.get_mut("envelopes").and_then(Value::as_array_mut)
            && !arr.iter().any(|existing| existing == envelope)
        {
            arr.push(envelope.clone());
        }
        if a2ui.get("fallbackText").is_none()
            && let Some(text) = fallback_text.filter(|t| !t.trim().is_empty())
        {
            a2ui["fallbackText"] = Value::String(text.to_string());
        }
        return true;
    }
    content.push(frame::a2ui_block(std::slice::from_ref(envelope), fallback_text));
    true
}

fn parse_arguments(args: &str) -> Value {
    if args.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(args).unwrap_or_else(|_| json!({"raw": args}))
}

/// Tool output arrives base64-encoded because it is raw bytes. Output that is
/// not UTF-8 is reported lossily rather than dropped: the host shows text and
/// this build never writes binary to a tool's stdout on purpose.
fn decode_base64(data: &str) -> String {
    use base64::Engine;
    match base64::engine::general_purpose::STANDARD.decode(data) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}
