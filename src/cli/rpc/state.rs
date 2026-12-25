//! Session state and the commands that read or change it.
//!
//! The daemon is the source of truth for the model, the history, and the
//! session's identity; this module keeps the projection the host asks for and
//! turns each host command into the one daemon request that answers it. Anything
//! the daemon cannot answer is derived here and marked partial in
//! `packages/docs-site/reference/protocol/rpc.mdx`.

use anyhow::Result;
use serde_json::{Value, json};

use crate::message::{ContentBlock, Role};
use crate::protocol::{Request, ServerEvent, SessionHistory};

use super::adapter::Adapter;
use super::frame;

/// The session projection the host reads through `get_state`.
pub(super) struct SessionState {
    pub(super) session_id: String,
    pub(super) session_name: Option<String>,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) thinking_level: Option<String>,
    pub(super) plan_mode: bool,
    pub(super) context_window: u64,
    /// What the last model call of this process left in the context.
    pub(super) context_tokens: u64,
    pub(super) message_count: usize,
}

impl SessionState {
    pub(super) fn from_history(history: &SessionHistory) -> Self {
        let SessionHistory {
            session_id,
            messages,
            provider_name,
            provider_model,
            reasoning_effort,
            ..
        } = history;
        Self {
            session_id: session_id.clone(),
            session_name: None,
            provider: provider_name.clone().unwrap_or_else(|| "horon".to_string()),
            model: provider_model.clone().unwrap_or_else(|| "unknown".to_string()),
            thinking_level: reasoning_effort.clone(),
            plan_mode: false,
            context_window: default_context_window(),
            context_tokens: 0,
            message_count: messages.len(),
        }
    }

    /// Follow what the daemon reports about the session.
    pub(super) fn observe(&mut self, event: &ServerEvent) {
        match event {
            ServerEvent::ModelChanged {
                model,
                provider_name,
                context_window,
                error: None,
                reasoning_effort,
                ..
            } => {
                self.model.clone_from(model);
                if let Some(provider) = provider_name {
                    self.provider.clone_from(provider);
                }
                if let Some(window) = context_window {
                    self.context_window = *window;
                }
                self.thinking_level.clone_from(reasoning_effort);
            }
            ServerEvent::ReasoningEffortChanged {
                effort, error: None, ..
            } => self.thinking_level.clone_from(effort),
            ServerEvent::SessionRenamed { session_id, title, .. } if *session_id == self.session_id => {
                self.session_name.clone_from(title);
            }
            ServerEvent::TokenUsage {
                input,
                output,
                cache_read_input,
                cache_creation_input,
            } => {
                self.context_tokens = crate::compaction::effective_context_tokens_from_usage(
                    &self.provider,
                    *input,
                    *cache_read_input,
                    *cache_creation_input,
                )
                .saturating_add(*output);
            }
            _ => {}
        }
    }

    fn context_usage(&self) -> Value {
        json!({
            "tokens": self.context_tokens,
            "contextWindow": self.context_window,
            "percent": context_percent(self.context_tokens, self.context_window),
        })
    }
}

/// What the host is told when neither the config nor the daemon names a window.
/// The value matches the daemon's own generic default.
fn default_context_window() -> u64 {
    200_000
}

impl Adapter {
    pub(super) fn state_frame(&self) -> Value {
        json!({
            "model": {"provider": self.state.provider, "id": self.state.model},
            "thinkingLevel": self.state.thinking_level,
            "isStreaming": self.prompt_in_flight,
            "isCompacting": false,
            "steeringMode": "all",
            "followUpMode": "all",
            "interruptMode": "immediate",
            "sessionId": self.state.session_id,
            "sessionName": self.state.session_name,
            "autoCompactionEnabled": true,
            "fastModeEnabled": false,
            "fastModeActive": false,
            "tokensPerSecond": Value::Null,
            "messageCount": self.state.message_count,
            "queuedMessageCount": 0,
            "todoPhases": self.todo_phases(),
            "contextUsage": self.state.context_usage(),
        })
    }

    /// The session's stored todos, which the model's own tool changes too.
    fn todo_phases(&self) -> Value {
        let todos = crate::todo::load_todos(&self.state.session_id).unwrap_or_else(|error| {
            crate::logging::warn(&format!("rpc: stored todos unavailable: {error}"));
            Vec::new()
        });
        todos_to_phases(&todos)
    }

    /// Ask the daemon for the catalog and project it into the host's model shape.
    pub(super) async fn available_models(&mut self) -> Result<Value> {
        let request = Request::GetModelCatalog {
            id: self.daemon.next_id(),
            subscribe_usage_updates: false,
        };
        let reply = match self.daemon.request_settled(&request).await {
            Ok(reply) => reply,
            Err(error) => return Err(error),
        };
        let ServerEvent::History(history) = reply else {
            anyhow::bail!("unexpected reply to get_model_catalog");
        };
        let SessionHistory {
            provider_name,
            provider_model,
            available_models,
            available_model_routes,
            ..
        } = *history;
        let provider = provider_name.unwrap_or_else(|| self.state.provider.clone());
        let profile = crate::config::config().providers.get(&provider).cloned();
        let base_url = match profile.as_ref() {
            Some(profile) => profile.base_url.clone(),
            None => String::new(),
        };

        // A route names the endpoint that serves the model; a bare model name
        // from an older daemon does not, so the profile's own name is used.
        let routes: Vec<(String, String)> = if available_model_routes.is_empty() {
            available_models
                .into_iter()
                .map(|model| (model, provider.clone()))
                .collect()
        } else {
            let mut routes: Vec<(String, String)> = Vec::new();
            for route in available_model_routes.into_iter().filter(|route| route.available) {
                if routes.iter().any(|(model, _)| model == &route.model) {
                    continue;
                }
                routes.push((route.model, route.provider));
            }
            routes
        };

        let models: Vec<Value> = routes
            .into_iter()
            .map(|(model, route_provider)| {
                let context_window = profile
                    .as_ref()
                    .and_then(|profile| {
                        profile
                            .models
                            .iter()
                            .find(|entry| entry.id == model)
                            .and_then(|entry| entry.context_window)
                    })
                    .unwrap_or_else(|| default_context_window() as usize);
                let thinking = profile
                    .as_ref()
                    .and_then(|profile| profile.models.iter().find(|entry| entry.id == model))
                    .and_then(|entry| entry.reasoning_effort.clone());
                json!({
                    "provider": route_provider,
                    "id": model,
                    "name": model,
                    "api": frame::API_METHOD,
                    "baseUrl": base_url,
                    "contextWindow": context_window,
                    "maxTokens": 8192,
                    "input": ["text"],
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                    "thinkingLevels": match thinking {
                        Some(level) => vec![level],
                        None => Vec::new(),
                    },
                })
            })
            .collect();

        let mut models = models;
        // The active model must be in the catalog, or a host that echoes the
        // list back cannot select it.
        if let Some(active) = provider_model
            && !models
                .iter()
                .any(|model| model.get("id").and_then(Value::as_str) == Some(active.as_str()))
        {
            models.push(json!({
                "provider": provider,
                "id": active,
                "name": active,
                "api": frame::API_METHOD,
                "baseUrl": base_url,
                "contextWindow": default_context_window(),
                "maxTokens": 8192,
                "input": ["text"],
                "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
            }));
        }
        Ok(json!({"models": models}))
    }

    pub(super) async fn set_model(&mut self, model: &str) -> Result<Value> {
        let request = Request::SetModel {
            id: self.daemon.next_id(),
            model: model.to_string(),
        };
        let reply = self.daemon.request_settled(&request).await?;
        match &reply {
            ServerEvent::ModelChanged { error: None, .. } => self.state.observe(&reply),
            ServerEvent::ModelChanged {
                error: Some(message), ..
            }
            | ServerEvent::Error { message, .. } => anyhow::bail!("{message}"),
            other => anyhow::bail!("unexpected reply to set_model: {other:?}"),
        }
        Ok(json!({"provider": self.state.provider, "id": self.state.model}))
    }

    pub(super) async fn set_thinking_level(&mut self, level: &str) -> Result<()> {
        let request = Request::SetReasoningEffort {
            id: self.daemon.next_id(),
            effort: level.to_string(),
            target_session_id: None,
        };
        match self.daemon.request_settled(&request).await {
            Ok(ServerEvent::ReasoningEffortChanged { effort, error, .. }) => {
                if let Some(error) = error {
                    anyhow::bail!("{error}");
                }
                self.state.thinking_level = effort;
                Ok(())
            }
            Ok(ServerEvent::Error { message, .. }) => Err(anyhow::anyhow!(message)),
            Ok(other) => Err(anyhow::anyhow!("unexpected reply to set_reasoning_effort: {other:?}")),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn set_session_name(&mut self, name: &str) -> Result<()> {
        let request = Request::RenameSession {
            id: self.daemon.next_id(),
            title: Some(name.to_string()),
        };
        match self.daemon.request_settled(&request).await {
            Ok(ServerEvent::Error { message, .. }) => Err(anyhow::anyhow!(message)),
            Ok(_) => {
                let name = name.trim();
                self.state.session_name = (!name.is_empty()).then(|| name.to_string());
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Store the host's todo phases in the session's todo file.
    ///
    /// A todo row is flat here and a phase is not, so the phase name becomes the
    /// row's group and the host's `blocked` status keeps the reason it waits on.
    pub(super) fn set_todos(&mut self, phases: &Value) -> Result<Value> {
        let todos = phases_to_todos(phases);
        // The whole read-modify-save holds the same lock the todo tool and an
        // operator edit take, so a concurrent writer cannot be overwritten by
        // this host's snapshot of the list.
        let _lock = crate::todo::lock_todos(&self.state.session_id)?;
        // A session with no todo file yet starts from an empty list, and the
        // review cycle compares against it rather than against nothing.
        let previous = crate::todo::load_todos(&self.state.session_id).unwrap_or_else(|error| {
            crate::logging::warn(&format!("rpc: previous todos unavailable: {error}"));
            Vec::new()
        });
        crate::todo::save_todos(&self.state.session_id, &todos)?;
        crate::todo::update_todo_review_cycle(&self.state.session_id, &previous, &todos)?;
        Ok(json!({"todoPhases": todos_to_phases(&todos)}))
    }

    pub(super) async fn compact(&mut self) -> Result<Value> {
        let request = Request::Compact {
            id: self.daemon.next_id(),
            method: None,
        };
        match self.daemon.request_settled(&request).await {
            Ok(ServerEvent::CompactResult { message, success, .. }) => {
                if success {
                    Ok(json!({"summary": message}))
                } else {
                    Err(anyhow::anyhow!(message))
                }
            }
            Ok(ServerEvent::Error { message, .. }) => Err(anyhow::anyhow!(message)),
            Ok(other) => Err(anyhow::anyhow!("unexpected reply to compact: {other:?}")),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn session_stats(&mut self) -> Result<Value> {
        let history = self.history().await?;
        let tokens = history
            .token_usage_totals
            .unwrap_or_else(crate::protocol::TokenUsageTotals::default);
        let messages = self.project_history(history.messages);
        let count = |role: &str| {
            messages
                .iter()
                .filter(|message| message.get("role").and_then(Value::as_str) == Some(role))
                .count()
        };
        // The daemon renders one tool row per call that has a result.
        let tool_results = count("toolResult");
        Ok(json!({
            "sessionId": self.state.session_id,
            "userMessages": count("user"),
            "assistantMessages": count("assistant"),
            "toolCalls": tool_results,
            "toolResults": tool_results,
            "totalMessages": messages.len(),
            "tokens": {
                "input": tokens.input_tokens,
                "output": tokens.output_tokens,
                "reasoning": 0,
                "cacheRead": tokens.cache_read_input_tokens,
                "cacheWrite": tokens.cache_creation_input_tokens,
                "total": tokens.input_tokens + tokens.output_tokens,
            },
            "premiumRequests": 0,
            "cost": 0,
            "contextUsage": self.state.context_usage(),
        }))
    }

    pub(super) async fn messages_frame(&mut self) -> Result<Value> {
        let history = self.history().await?;
        let messages = self.project_history(history.messages);
        Ok(json!({"messages": messages, "totalMessages": messages.len()}))
    }

    async fn history(&mut self) -> Result<Box<SessionHistory>> {
        let request = Request::GetHistory {
            id: self.daemon.next_id(),
        };
        match self.daemon.request_settled(&request).await? {
            ServerEvent::History(history) => Ok(history),
            ServerEvent::Error { message, .. } => anyhow::bail!("{message}"),
            _ => anyhow::bail!("unexpected reply to get_history"),
        }
    }

    /// The session's stored messages, in the host's `AgentMessage` shapes.
    fn project_history(&self, messages: Vec<crate::protocol::HistoryMessage>) -> Vec<Value> {
        if self.a2ui_negotiated && messages.is_empty() && !self.recorded_turn_messages.is_empty() {
            return self.recorded_turn_messages.clone();
        }

        let mut projected: Vec<Value> = messages
            .into_iter()
            .map(|message| self.project_history_message(message))
            .collect();

        if self.a2ui_negotiated {
            let disk_a2ui = self.load_session_assistant_a2ui_blocks();
            let a2ui_by_assistant = if disk_a2ui.iter().any(|blocks| !blocks.is_empty()) {
                disk_a2ui
            } else {
                collect_recorded_assistant_a2ui_blocks(&self.recorded_turn_messages)
            };
            attach_assistant_a2ui_blocks(&mut projected, &a2ui_by_assistant);
        }

        projected
    }

    fn project_history_message(&self, message: crate::protocol::HistoryMessage) -> Value {
        let timestamp = frame::now_ms();
        match message.role.as_str() {
            "user" => json!({
                "role": "user",
                "content": [frame::text_block(&message.content)],
                "attribution": "user",
                "timestamp": timestamp,
            }),
            "assistant" => json!({
                "role": "assistant",
                "content": [frame::text_block(&message.content)],
                "api": frame::API_METHOD,
                "provider": self.state.provider,
                "model": self.state.model,
                "usage": frame::usage(0, 0, 0, 0),
                "stopReason": "stop",
                "timestamp": timestamp,
            }),
            "tool" => {
                // A tool row whose call data is gone still renders the
                // output it produced, just without an id or a name.
                let call = message.tool_data.clone().unwrap_or_else(|| {
                    crate::logging::warn("rpc: a tool message has no call data");
                    Default::default()
                });
                json!({
                    "role": "toolResult",
                    "toolCallId": call.id,
                    "toolName": call.name,
                    "content": [frame::text_block(&message.content)],
                    "details": {},
                    "timestamp": timestamp,
                })
            }
            _ => json!({
                "role": "user",
                "content": [frame::text_block(&message.content)],
                "attribution": "user",
                "timestamp": timestamp,
            }),
        }
    }

    fn load_session_assistant_a2ui_blocks(&self) -> Vec<Vec<Value>> {
        if self.state.session_id.is_empty() {
            return Vec::new();
        }
        let session = match crate::session::Session::load(&self.state.session_id) {
            Ok(session) => session,
            Err(_) => return Vec::new(),
        };
        let mut per_assistant = Vec::new();
        for msg in session.visible_conversation_messages() {
            if msg.role != Role::Assistant {
                continue;
            }
            let mut has_rendered_assistant = false;
            let mut a2ui_blocks = Vec::new();
            for block in &msg.content {
                match block {
                    ContentBlock::Text { text, .. }
                    | ContentBlock::Reasoning { text }
                    | ContentBlock::ReasoningTrace { text }
                    | ContentBlock::AnthropicThinking { thinking: text, .. }
                        if !text.is_empty() =>
                    {
                        has_rendered_assistant = true;
                    }
                    ContentBlock::OpenAIReasoning { summary, .. } if !summary.is_empty() => {
                        has_rendered_assistant = true;
                    }
                    ContentBlock::ToolUse { .. } => {
                        has_rendered_assistant = true;
                    }
                    ContentBlock::A2ui {
                        envelopes,
                        fallback_text,
                    } => {
                        has_rendered_assistant = true;
                        a2ui_blocks.push(frame::a2ui_block(envelopes, fallback_text.as_deref()));
                    }
                    _ => {}
                }
            }
            if has_rendered_assistant {
                per_assistant.push(a2ui_blocks);
            }
        }
        per_assistant
    }

    /// Run one shell command for the host. Horon has no request that runs a
    /// command outside a turn, so the adapter runs it itself.
    pub(super) async fn run_bash(&mut self, command: &str) -> Result<Value> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        crate::tool::validate_direct_bash_policy(&self.state.session_id, command, &cwd, self.state.plan_mode).await?;
        let output = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&cwd)
            .output()
            .await?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        let total_lines = text.lines().count();
        let total_bytes = text.len();
        Ok(json!({
            "output": text,
            "exitCode": output.status.code(),
            "cancelled": false,
            "timedOut": false,
            "truncated": false,
            "totalLines": total_lines,
            "totalBytes": total_bytes,
            "outputLines": total_lines,
            "outputBytes": total_bytes,
            "workingDir": cwd.display().to_string(),
        }))
    }
}

fn context_percent(tokens: u64, window: u64) -> f64 {
    if window == 0 {
        return 0.0;
    }
    (tokens as f64 / window as f64) * 100.0
}

fn collect_recorded_assistant_a2ui_blocks(messages: &[Value]) -> Vec<Vec<Value>> {
    messages
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
        .map(|message| {
            message
                .get("content")
                .and_then(Value::as_array)
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|block| block.get("type").and_then(Value::as_str) == Some("a2ui"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_else(Vec::new)
        })
        .collect()
}

fn attach_assistant_a2ui_blocks(projected: &mut [Value], a2ui_by_assistant: &[Vec<Value>]) {
    if a2ui_by_assistant.is_empty() {
        return;
    }
    let mut assistant_idx = 0usize;
    for message in projected.iter_mut() {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if let Some(a2ui_blocks) = a2ui_by_assistant.get(assistant_idx)
            && !a2ui_blocks.is_empty()
            && let Some(content) = message.get_mut("content").and_then(Value::as_array_mut)
        {
            content.extend(a2ui_blocks.iter().cloned());
        }
        assistant_idx += 1;
    }
}

/// Flatten the host's phases into the session's todo rows, one group per phase.
fn phases_to_todos(phases: &Value) -> Vec<crate::todo::TodoItem> {
    let mut todos = Vec::new();
    let Some(phases) = phases.as_array() else {
        return todos;
    };
    for (phase_index, phase) in phases.iter().enumerate() {
        let phase_id = format!("phase-{phase_index}");
        // A phase without a name still groups its tasks, just without a label.
        let group = phase.get("name").and_then(Value::as_str).unwrap_or("");
        let group = (!group.is_empty()).then(|| group.to_string());
        let Some(tasks) = phase.get("tasks").and_then(Value::as_array) else {
            continue;
        };
        for (index, task) in tasks.iter().enumerate() {
            let Some(content) = task.get("content").and_then(Value::as_str) else {
                continue;
            };
            if content.is_empty() {
                continue;
            }
            let content = content.to_string();
            let (status, blocker) = match task.get("status").and_then(Value::as_str) {
                Some("in_progress") => ("in_progress", None),
                Some("completed") => ("completed", None),
                Some("abandoned") => ("abandoned", None),
                // Horon keeps a blocked todo and the reason it waits on, so the
                // host's `blocker` travels with the item.
                Some("blocked") => (
                    "blocked",
                    task.get("blocker").and_then(Value::as_str).map(str::to_string),
                ),
                _ => ("pending", None),
            };
            todos.push(crate::todo::TodoItem {
                content,
                status: status.to_string(),
                priority: "medium".to_string(),
                id: format!("{phase_id}-{index}"),
                group: group.clone(),
                blocker,
                ..Default::default()
            });
        }
    }
    todos
}

/// Rebuild the host's phases from the session's todo rows.
fn todos_to_phases(todos: &[crate::todo::TodoItem]) -> Value {
    let mut phases: Vec<(String, Vec<Value>)> = Vec::new();
    for todo in todos {
        let name = todo.group.clone().unwrap_or_else(|| "Tasks".to_string());
        let mut task = json!({"content": todo.content, "status": todo.status});
        if let Some(blocker) = &todo.blocker {
            task["blocker"] = json!(blocker);
        }
        match phases.iter_mut().find(|(phase, _)| *phase == name) {
            Some((_, tasks)) => tasks.push(task),
            None => phases.push((name, vec![task])),
        }
    }
    Value::Array(
        phases
            .into_iter()
            .map(|(name, tasks)| json!({"name": name, "tasks": tasks}))
            .collect(),
    )
}
