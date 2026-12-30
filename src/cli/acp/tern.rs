//! Native Rust Tern presentation adapter for `horon acp`.
//!
//! Adapts Horon's ACP tool cards, plans, verdicts, prompt usage, metered spend,
//! and live background/subagent/image events directly for Tern's GUI surfaces.
//! Strictly gated on `clientInfo.name == "tern"` (and for live events / card
//! transforms, absent `_meta["horon-agent"].taskTranscript`) so all non-Tern
//! ACP v1/v2 clients stay untouched and coexistence with `packages/tern-plugin`
//! produces zero duplicates.

use crate::protocol::ServerEvent;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod idle_tests;
#[cfg(test)]
mod launch_tests;
mod live;
pub(super) mod menu;
pub(super) mod run;
#[cfg(test)]
mod runtime_tests;
mod spend;
#[cfg(test)]
mod tests;
mod text;
use live::TernLive;
use spend::SpendTracker;
pub(super) use spend::TokenCounts;

/// True when the ACP client identified itself as Tern (`clientInfo.name` in v1
/// or `info.name` in v2).
pub(super) fn is_tern_client_info(client_info: Option<&Value>) -> bool {
    client_info.and_then(|info| info.get("name")).and_then(Value::as_str) == Some("tern")
}

/// True when the client explicitly asked for the `taskTranscript` extension
/// (set by `packages/tern-plugin/acp.py`).
pub(super) fn client_requested_task_transcript(client_capabilities: &Value) -> bool {
    client_capabilities
        .pointer("/_meta/horon-agent/taskTranscript")
        .and_then(Value::as_bool)
        == Some(true)
}

/// True when the client wraps this process but leaves the presentation to it
/// (newer `packages/tern-plugin/acp.py`).
fn client_requested_native_presentation(client_capabilities: &Value) -> bool {
    client_capabilities
        .pointer("/_meta/horon-agent/nativePresentation")
        .and_then(Value::as_bool)
        == Some(true)
}

/// Whether this process draws Tern's cards itself: for Tern, unless a wrapper
/// asked for the raw child transcript to draw them.
pub(super) fn presents_natively(client_info: Option<&Value>, client_capabilities: &Value) -> bool {
    is_tern_client_info(client_info)
        && (!client_requested_task_transcript(client_capabilities)
            || client_requested_native_presentation(client_capabilities))
}

/// Confirm to a wrapper that asked for it that this process presents natively.
/// An older build leaves the field out, and the wrapper draws the cards.
pub(super) fn attach_initialize_capability(
    result: &mut Value,
    capabilities_key: &str,
    client_info: Option<&Value>,
    client_capabilities: &Value,
) {
    if client_requested_native_presentation(client_capabilities)
        && presents_natively(client_info, client_capabilities)
        && let Some(capabilities) = result.get_mut(capabilities_key)
    {
        capabilities["_meta"]["horon-agent"]["nativePresentation"] = json!(true);
    }
}

/// Drop what the client did not say it can show.
pub(super) fn retain_supported(updates: &mut Vec<(String, Value)>, client_capabilities: &Value) {
    if !client_capabilities
        .pointer("/session/notices")
        .is_some_and(Value::is_object)
    {
        updates.retain(|(_, update)| update["sessionUpdate"] != "notice");
    }
}

/// Add top-level `usage` on a v1 `session/prompt` response strictly for Tern.
pub(super) fn adapt_prompt_response(response: &mut Value) {
    let Some(obj) = response.as_object_mut() else {
        return;
    };
    if !obj.contains_key("stopReason") || obj.contains_key("usage") {
        return;
    }
    let Some(usage) = obj
        .get("_meta")
        .and_then(|meta| meta.get("horon-agent"))
        .and_then(|agent| agent.get("usage"))
        .filter(|usage| usage.is_object())
        .cloned()
    else {
        return;
    };
    obj.insert("usage".to_owned(), usage);
}

/// The effort levels a session offers. A provider that names none for its model
/// still takes the common ladder, which is what the terminal client lists.
fn efforts(state: &super::SessionUiState) -> Vec<&'static str> {
    let known = super::available_efforts(state);
    if known.is_empty() {
        horon_agent_tool_types::slash::EFFORT_LEVELS.to_vec()
    } else {
        known
    }
}

/// The rows of Tern's `/` menu for a session in `state`.
pub(super) fn available_commands(state: &super::SessionUiState, commands: &menu::SessionCommands) -> Vec<Value> {
    let values = menu::Values {
        models: &state.available_models,
        efforts: &efforts(state),
    };
    menu::rows(crate::config::config().effective_language(), commands, &values)
}

#[derive(Clone, Debug)]
struct TrackedCall {
    original: String,
    name: String,
    data: Map<String, Value>,
}

/// Per-session Tern presentation state shared by live prompts, side-channel
/// background notices, and history replay.
pub(super) struct TernSessionState {
    calls: HashMap<String, TrackedCall>,
    live: TernLive,
    spend: SpendTracker,
    /// The commands only this session has, for the `/` menu.
    pub(super) commands: menu::SessionCommands,
}

impl TernSessionState {
    pub(super) fn new(session_id: String, home: Option<PathBuf>) -> Self {
        Self {
            calls: HashMap::new(),
            live: TernLive::new(session_id, home.clone()),
            spend: SpendTracker::new(home),
            commands: menu::SessionCommands::default(),
        }
    }

    pub(super) fn set_session_id(&mut self, session_id: &str) {
        self.live.set_session_id(session_id);
    }

    pub(super) fn record_tokens(
        &mut self,
        provider: &str,
        profile: Option<&str>,
        model: &str,
        counts: TokenCounts,
    ) -> Option<Value> {
        self.spend.select(provider, profile, model);
        self.spend.record(counts)
    }

    /// Translate daemon live events (`Notification(background_task)`,
    /// `SwarmStatus`, `SidePaneImages`, `BatchProgress`, `BackgroundWork`).
    pub(super) fn on_server_event(
        &mut self,
        event: &ServerEvent,
        include_terminal_bg: bool,
        v2: bool,
    ) -> (bool, Vec<(String, Value)>) {
        let (consumed, mut updates) = self.live.on_server_event(event, include_terminal_bg, v2);
        // A child's calls get the same cards as the session's own.
        for (session, update) in &mut updates {
            if !self.live.is_session(session) {
                self.adapt_update_in_place(update, None);
            }
        }
        (consumed, updates)
    }

    /// Adapt one outgoing `session/update` payload for Tern's native cards and
    /// collect any follow-up live updates (subagent spawn/finish, generated
    /// image previews).
    pub(super) fn adapt_session_update(
        &mut self,
        update: &mut Value,
        cwd: Option<&Path>,
        emit_live_tool_events: bool,
        allow_disk_images: bool,
        v2: bool,
    ) -> Vec<(String, Value)> {
        let original = self.capture_original_tool_name(update);
        self.adapt_update_in_place(update, cwd);
        if emit_live_tool_events
            && matches!(
                update.get("sessionUpdate").and_then(Value::as_str),
                Some("tool_call" | "tool_call_update")
            )
        {
            return self
                .live
                .on_tool_update(original.as_deref(), update, allow_disk_images, v2);
        }
        Vec::new()
    }

    fn capture_original_tool_name(&self, update: &Value) -> Option<String> {
        let kind = update.get("sessionUpdate").and_then(Value::as_str)?;
        if !matches!(kind, "tool_call" | "tool_call_update") {
            return None;
        }
        let call_id = update.get("toolCallId").and_then(Value::as_str)?;
        if kind == "tool_call" {
            return update.get("name").and_then(Value::as_str).map(str::to_owned);
        }
        update
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.calls.get(call_id).map(|tracked| tracked.original.clone()))
    }

    fn adapt_update_in_place(&mut self, update: &mut Value, cwd: Option<&Path>) -> bool {
        let Some(event) = update.get("sessionUpdate").and_then(Value::as_str).map(str::to_owned) else {
            return false;
        };
        if event == "plan" {
            return self.fold_plan_into_todo(update);
        }
        if !matches!(event.as_str(), "tool_call" | "tool_call_update") {
            return false;
        }
        let Some(call_id) = update.get("toolCallId").and_then(Value::as_str).map(str::to_owned) else {
            return false;
        };
        if event == "tool_call" {
            self.calls.remove(&call_id);
        }
        let prev = self.calls.get(&call_id).cloned();
        let original = update
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| prev.as_ref().map(|entry| entry.original.clone()));

        if let Some(content) = update.get("content") {
            let valid = content
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object));
            if !valid {
                return false;
            }
        }

        let mut data = prev.as_ref().map(|entry| entry.data.clone()).unwrap_or_else(Map::new);
        let name: Option<String>;
        if let Some(orig) = original.as_deref()
            && matches!(
                orig,
                "read" | "agentgrep" | "bash" | "task" | "ask" | "monitor" | "mcp_call"
            )
            && let Some(raw_input) = update.get_mut("rawInput").and_then(Value::as_object_mut)
        {
            let adapted = adapt_tool_input(orig, raw_input);
            data = raw_input.clone();
            if let Some(obj) = update.as_object_mut() {
                obj.insert("name".to_owned(), Value::String(adapted.clone()));
            }
            name = Some(adapted);
        } else {
            name = prev.map(|entry| entry.name).or_else(|| original.clone());
        }

        let has_raw_output = update.get("rawOutput").is_some_and(Value::is_object);
        let is_v2_final = !has_raw_output
            && update.get("capabilities") == Some(&Value::Null)
            && matches!(
                update.get("status").and_then(Value::as_str),
                Some("completed" | "failed" | "cancelled")
            );
        if !has_raw_output && !is_v2_final {
            if let (Some(orig), Some(cur_name)) = (original.as_deref(), name.as_deref())
                && matches!(
                    orig,
                    "read"
                        | "agentgrep"
                        | "bash"
                        | "task"
                        | "ls"
                        | "ask"
                        | "web_search"
                        | "monitor"
                        | "mcp_call"
                        | "ast_edit"
                        | "undo"
                        | "redo"
                        | "todo"
                        | "generate_image"
                )
            {
                let keep = if cur_name == "ask" {
                    data
                } else {
                    let mut subset = Map::new();
                    for key in ["path", "paths_only"] {
                        if let Some(val) = data.get(key) {
                            subset.insert(key.to_owned(), val.clone());
                        }
                    }
                    subset
                };
                self.calls.insert(
                    call_id,
                    TrackedCall {
                        original: orig.to_owned(),
                        name: cur_name.to_owned(),
                        data: keep,
                    },
                );
            }
            if matches!(name.as_deref(), Some("ast_edit" | "undo" | "redo"))
                && update.get("content").and_then(Value::as_array).is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item.get("type").and_then(Value::as_str) == Some("diff"))
                })
                && let Some(obj) = update.as_object_mut()
            {
                obj.insert("name".to_owned(), Value::String("edit".to_owned()));
                return true;
            }
            return update.get("rawInput").is_some() && update.get("name").is_some();
        }

        self.calls.remove(&call_id);
        let mut changed = false;
        let verdict = update
            .get("_meta")
            .and_then(|meta| meta.get("horon-agent"))
            .and_then(|agent| agent.get("verdict"))
            .and_then(Value::as_str);
        if matches!(verdict, Some("failed" | "rejected" | "interrupted"))
            && update.get("status").and_then(Value::as_str) == Some("completed")
            && let Some(obj) = update.as_object_mut()
        {
            obj.insert("status".to_owned(), Value::String("failed".to_owned()));
            changed = true;
        }

        let Some(text) = update
            .get("rawOutput")
            .and_then(|raw| raw.get("output"))
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return changed;
        };

        if update.get("status").and_then(Value::as_str) == Some("failed") {
            if name.as_deref() == Some("bash")
                && let Some(code) = parse_trailing_exit_code(&text)
                && let Some(raw_output) = update.get_mut("rawOutput").and_then(Value::as_object_mut)
                && !raw_output.contains_key("exit_code")
            {
                raw_output.insert("exit_code".to_owned(), json!(code));
                return true;
            }
            return changed;
        }

        let Some(cur_name) = name.as_deref() else {
            return changed;
        };
        if !matches!(
            cur_name,
            "read" | "ls" | "grep" | "glob" | "find" | "web_search" | "ask"
        ) {
            return changed;
        }

        let Some(target_idx) = update.get("content").and_then(Value::as_array).and_then(|items| {
            items.iter().position(|item| {
                item.get("type").and_then(Value::as_str) == Some("content")
                    && item
                        .get("content")
                        .and_then(|block| block.get("type"))
                        .and_then(Value::as_str)
                        == Some("text")
                    && item
                        .get("content")
                        .and_then(|block| block.get("text"))
                        .and_then(Value::as_str)
                        == Some(text.as_str())
            })
        }) else {
            return changed;
        };

        let Some(transform) = build_card_transform(cur_name, &text, &data, cwd) else {
            return changed;
        };
        apply_card_transform(update, target_idx, transform);
        true
    }

    fn fold_plan_into_todo(&self, update: &mut Value) -> bool {
        let Some(entries) = update.get("entries").filter(|v| v.is_array()).cloned() else {
            return false;
        };
        let mut active_todos = self
            .calls
            .iter()
            .filter(|(_, tracked)| tracked.original == "todo")
            .map(|(call_id, _)| call_id.clone());
        let Some(first) = active_todos.next() else {
            return false;
        };
        if active_todos.next().is_some() {
            return false;
        }
        *update = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": first,
            "rawInput": { "todos": entries },
        });
        true
    }
}

fn adapt_tool_input(name: &str, data: &mut Map<String, Value>) -> String {
    if matches!(name, "bash" | "task" | "monitor")
        && let Some(intent) = data.get("intent").and_then(Value::as_str).map(str::to_owned)
        && !data.contains_key("description")
    {
        data.insert("description".to_owned(), Value::String(intent));
    }
    match name {
        "read" => {
            let path = data
                .get("file_path")
                .and_then(Value::as_str)
                .or_else(|| data.get("path").and_then(Value::as_str))
                .map(str::to_owned);
            if let Some(path) = path
                && (path.starts_with("https://") || path.starts_with("http://"))
                && !data.contains_key("url")
            {
                data.insert("url".to_owned(), Value::String(path));
            }
            if ["start_line", "end_line", "offset", "limit"]
                .iter()
                .any(|key| data.contains_key(*key))
            {
                let start = match data.get("start_line") {
                    Some(val) => val.as_i64(),
                    None => match data.get("offset") {
                        Some(val) => val.as_i64().map(|n| n.saturating_add(1)),
                        None => Some(1),
                    },
                };
                if let Some(start) = start
                    && start > 0
                {
                    if !data.contains_key("StartLine") {
                        data.insert("StartLine".to_owned(), json!(start));
                    }
                    let end = match data.get("end_line") {
                        Some(val) => val.as_i64(),
                        None => data
                            .get("limit")
                            .and_then(Value::as_i64)
                            .map(|limit| start.saturating_add(limit).saturating_sub(1)),
                    };
                    if let Some(end) = end
                        && end >= start
                        && !data.contains_key("EndLine")
                    {
                        data.insert("EndLine".to_owned(), json!(end));
                    }
                }
            }
            name.to_owned()
        }
        "agentgrep" => {
            let mode = data.get("mode").and_then(Value::as_str).unwrap_or("grep").to_owned();
            if matches!(mode.as_str(), "grep" | "find") {
                if !data.contains_key("pattern") {
                    let pattern = nonempty_str(data.get("query"))
                        .or_else(|| nonempty_str(data.get("glob")))
                        .unwrap_or("*")
                        .to_owned();
                    data.insert("pattern".to_owned(), Value::String(pattern));
                }
                if mode == "grep" && !data.contains_key("output_mode") {
                    let output_mode = if is_truthy(data.get("paths_only")) {
                        "files_with_matches"
                    } else {
                        "content"
                    };
                    data.insert("output_mode".to_owned(), Value::String(output_mode.to_owned()));
                }
                if mode == "find" {
                    return "glob".to_owned();
                }
                return "grep".to_owned();
            }
            if mode == "locate" {
                return "find".to_owned();
            }
            name.to_owned()
        }
        "ask" => {
            if let Some(questions) = data.get_mut("questions").and_then(Value::as_array_mut) {
                for q in questions {
                    if let Some(obj) = q.as_object_mut()
                        && obj.get("multi") == Some(&Value::Bool(true))
                        && !obj.contains_key("multiSelect")
                    {
                        obj.insert("multiSelect".to_owned(), Value::Bool(true));
                    }
                }
            }
            name.to_owned()
        }
        "mcp_call" => {
            if is_truthy(data.get("server")) && is_truthy(data.get("tool")) && !data.contains_key("arguments") {
                data.insert("arguments".to_owned(), json!({}));
            }
            name.to_owned()
        }
        "task" => {
            if let Some(tasks_val) = data.get("tasks").and_then(Value::as_array) {
                let tasks: Vec<&Map<String, Value>> = tasks_val
                    .iter()
                    .filter_map(Value::as_object)
                    .filter(|obj| obj.get("task").and_then(Value::as_str).is_some())
                    .collect();
                if !tasks.is_empty() {
                    let prompt = tasks
                        .iter()
                        .filter_map(|t| t.get("task").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    let labels: Vec<String> = tasks
                        .iter()
                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                        .map(str::to_owned)
                        .collect();
                    let subagent_type = if tasks.len() == 1 {
                        nonempty_str(tasks[0].get("agent")).map(str::to_owned)
                    } else {
                        None
                    };
                    if !data.contains_key("prompt") {
                        data.insert("prompt".to_owned(), Value::String(prompt));
                    }
                    if !labels.is_empty() && !data.contains_key("description") {
                        data.insert("description".to_owned(), Value::String(labels.join(", ")));
                    }
                    if let Some(agent) = subagent_type
                        && !data.contains_key("subagent_type")
                    {
                        data.insert("subagent_type".to_owned(), Value::String(agent));
                    }
                }
            }
            name.to_owned()
        }
        _ => name.to_owned(),
    }
}

struct CardTransform {
    text: String,
    locations: Option<Vec<Value>>,
    tool_response: Option<Value>,
    ask_input: Option<Value>,
    rename_to: Option<String>,
}

impl CardTransform {
    fn text_only(text: String) -> Self {
        Self {
            text,
            locations: None,
            tool_response: None,
            ask_input: None,
            rename_to: None,
        }
    }
}

fn apply_card_transform(update: &mut Value, target_idx: usize, transform: CardTransform) {
    if let Some(block_text) = update
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|items| items.get_mut(target_idx))
        .and_then(|item| item.get_mut("content"))
        .and_then(Value::as_object_mut)
    {
        block_text.insert("text".to_owned(), Value::String(transform.text));
    }
    let Some(obj) = update.as_object_mut() else {
        return;
    };
    if let Some(locations) = transform.locations {
        obj.insert("locations".to_owned(), Value::Array(locations));
    }
    if let Some(tool_response) = transform.tool_response {
        let meta = obj.entry("_meta").or_insert_with(|| json!({}));
        if let Some(meta_obj) = meta.as_object_mut() {
            let cc = meta_obj.entry("claudeCode").or_insert_with(|| json!({}));
            if let Some(cc_obj) = cc.as_object_mut()
                && !cc_obj.contains_key("toolResponse")
            {
                cc_obj.insert("toolResponse".to_owned(), tool_response);
            }
        }
    }
    if let Some(ask_input) = transform.ask_input {
        obj.insert("rawInput".to_owned(), ask_input);
    }
    if let Some(rename) = transform.rename_to {
        obj.insert("name".to_owned(), Value::String(rename));
    }
}

fn build_card_transform(
    name: &str,
    text: &str,
    data: &Map<String, Value>,
    cwd: Option<&Path>,
) -> Option<CardTransform> {
    let paths_only = is_truthy(data.get("paths_only"));
    match name {
        "read" => format_read_hashlines(text).map(CardTransform::text_only),
        "ls" => {
            if let Some(formatted) = format_ls_tree(text) {
                return Some(CardTransform::text_only(formatted));
            }
            fallback_generic_card(name, text, paths_only)
        }
        "grep" if !paths_only => format_grep_matches(text).map(CardTransform::text_only),
        "glob" if !paths_only => {
            if let Some(formatted) = format_glob_files(text) {
                return Some(CardTransform::text_only(formatted));
            }
            fallback_generic_card(name, text, paths_only)
        }
        "find" => {
            if let Some(locations) = parse_locate_hits(text, data, cwd) {
                return Some(CardTransform {
                    text: text.to_owned(),
                    locations: Some(locations),
                    tool_response: None,
                    ask_input: None,
                    rename_to: None,
                });
            }
            fallback_generic_card(name, text, paths_only)
        }
        "web_search" => {
            let hits = parse_web_search_sources(text);
            if !hits.is_empty() {
                return Some(CardTransform {
                    text: text.to_owned(),
                    locations: None,
                    tool_response: Some(json!({ "results": [text, { "content": hits }] })),
                    ask_input: None,
                    rename_to: None,
                });
            }
            fallback_generic_card(name, text, paths_only)
        }
        "ask" => {
            if let Some(ask_input) = parse_ask_answers(text, data) {
                return Some(CardTransform {
                    text: text.to_owned(),
                    locations: None,
                    tool_response: None,
                    ask_input: Some(ask_input),
                    rename_to: None,
                });
            }
            fallback_generic_card(name, text, paths_only)
        }
        _ => None,
    }
}

fn fallback_generic_card(name: &str, text: &str, paths_only: bool) -> Option<CardTransform> {
    if matches!(name, "ls" | "glob" | "find" | "web_search" | "ask") && !text.is_empty() && !paths_only {
        return Some(CardTransform {
            text: text.to_owned(),
            locations: None,
            tool_response: None,
            ask_input: None,
            rename_to: Some(format!("Horon {name}")),
        });
    }
    None
}

fn format_read_hashlines(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut saw_line = false;
    for chunk in text.split_inclusive('\n') {
        saw_line = true;
        let (line, ending) = match chunk.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (chunk, ""),
        };
        let (num, rest) = parse_hashline_prefix(line)?;
        out.push_str(num);
        out.push('\t');
        out.push_str(rest);
        out.push_str(ending);
    }
    saw_line.then_some(out)
}

fn parse_hashline_prefix(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start_matches(' ');
    let (digits, after_hash) = trimmed.split_once('#')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = after_hash.as_bytes().get(..5)?;
    if prefix[4] != b':' {
        return None;
    }
    let hash = &prefix[..4];
    let valid_hash = hash == b"----" || hash.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
    // All 5 prefix bytes are ASCII, so byte index 5 is guaranteed a UTF-8 char boundary.
    valid_hash.then(|| (digits, &after_hash[5..]))
}

fn format_ls_tree(text: &str) -> Option<String> {
    let (tree, footer) = text.rsplit_once("\n\n")?;
    if tree.is_empty() || !is_ls_footer(footer) {
        return None;
    }
    let mut out = String::with_capacity(tree.len() + 32);
    for (idx, line) in tree.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let spaces_len = line.len() - line.trim_start_matches(' ').len();
        let rest = &line[spaces_len..];
        if rest.starts_with(|c: char| !c.is_whitespace()) {
            out.push_str(&line[..spaces_len]);
            out.push_str("- ");
            out.push_str(rest);
        } else {
            out.push_str(line);
        }
    }
    Some(out)
}

fn is_ls_footer(footer: &str) -> bool {
    let Some((files, rest)) = footer.split_once(" files, ") else {
        return false;
    };
    let Some(dirs) = rest.strip_suffix(" directories") else {
        return false;
    };
    is_ascii_digits(files) && is_ascii_digits(dirs)
}

fn format_grep_matches(text: &str) -> Option<String> {
    let (header, body) = match text.split_once("\n\n") {
        Some((h, b)) => (h, b),
        None => (text, ""),
    };
    let total = parse_grep_header_total(header)?;
    if body.is_empty() && total == 0 {
        return Some("No matches found".to_owned());
    }
    let mut rows = Vec::new();
    let mut count = 0usize;
    for block in body.split("\n\n") {
        let (path, lines) = block.split_once('\n')?;
        if path.is_empty() || lines.is_empty() {
            return None;
        }
        for line in lines.lines() {
            if let Some((sep, line_no, body_text)) = parse_grep_row(line) {
                rows.push(format!("{path}{sep}{line_no}{sep}{body_text}"));
                if sep == ':' {
                    count += 1;
                }
            } else if !line.starts_with("  symbols: ") && !line.starts_with("    - ") {
                return None;
            }
        }
    }
    if !rows.is_empty() && count == total {
        Some(rows.join("\n"))
    } else {
        None
    }
}

fn parse_grep_header_total(header: &str) -> Option<usize> {
    let (first, second) = header.split_once('\n')?;
    if !first.starts_with("query: ") {
        return None;
    }
    let rest = second.strip_prefix("matches: ")?;
    let (total_str, files_part) = rest.split_once(" in ")?;
    let files_str = files_part.strip_suffix(" files")?;
    if !is_ascii_digits(total_str) || !is_ascii_digits(files_str) {
        return None;
    }
    let Ok(total) = total_str.parse::<usize>() else {
        return None;
    };
    Some(total)
}

fn parse_grep_row(line: &str) -> Option<(char, &str, &str)> {
    let (sep, rest) = if let Some(after) = line.strip_prefix("      - @ ") {
        (':', after)
    } else if let Some(after) = line.strip_prefix("  @ ") {
        (':', after)
    } else {
        let after = line.strip_prefix("    ")?;
        ('-', after)
    };
    let (line_no, text) = rest.split_once(' ')?;
    if !is_ascii_digits(line_no) {
        return None;
    }
    Some((sep, line_no, text))
}

fn format_glob_files(text: &str) -> Option<String> {
    let (first, rest) = text.split_once('\n')?;
    if !first.starts_with("query: ") {
        return None;
    }
    let second = rest.split('\n').next().unwrap_or("");
    let count_str = second.strip_prefix("top files: ")?;
    if !is_ascii_digits(count_str) {
        return None;
    }
    let expected = match count_str.parse::<usize>() {
        Ok(n) => n,
        Err(_) => return None,
    };
    let mut paths = Vec::new();
    for line in text.lines() {
        if let Some((num, path)) = line.split_once(". ")
            && is_ascii_digits(num)
            && !path.is_empty()
        {
            paths.push(path);
        }
    }
    if paths.len() == expected {
        Some(if paths.is_empty() {
            "No files found".to_owned()
        } else {
            paths.join("\n")
        })
    } else {
        None
    }
}

fn parse_locate_hits(text: &str, data: &Map<String, Value>, cwd: Option<&Path>) -> Option<Vec<Value>> {
    if !text.starts_with("locate: ") {
        return None;
    }
    let mut hits: Vec<(&str, u64)> = Vec::new();
    for line in text.lines() {
        if let Some((num, rest)) = line.split_once(". ")
            && is_ascii_digits(num)
            && let Some((loc, after_score)) = rest.split_once("  score ")
            && after_score.contains("  matched: ")
            && let Some((path_part, range_part)) = loc.rsplit_once(':')
            && let Some((start_str, end_str)) = range_part.split_once('-')
            && is_ascii_digits(start_str)
            && is_ascii_digits(end_str)
            && start_str.len() <= 9
            && let Ok(line_no) = start_str.parse::<u64>()
        {
            hits.push((path_part, line_no));
        }
    }
    if hits.is_empty() && !text.contains("\nconfidence: none.") {
        return None;
    }
    let root = data
        .get("path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let base = if root.is_absolute() {
        root
    } else if let Some(cwd) = cwd {
        cwd.join(root)
    } else {
        match std::env::current_dir() {
            Ok(dir) => dir.join(root),
            Err(_) => root,
        }
    };
    let locations = hits
        .into_iter()
        .map(|(path, line)| {
            let joined = base.join(path);
            json!({
                "path": normalize_path_lexical(&joined).display().to_string(),
                "line": line,
            })
        })
        .collect();
    Some(locations)
}

fn normalize_path_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn parse_web_search_sources(text: &str) -> Vec<Value> {
    let lines: Vec<&str> = text.lines().collect();
    let mut hits = Vec::new();
    for pair in lines.windows(2) {
        let Some((num, rest)) = pair[0].split_once(". **") else {
            continue;
        };
        if !is_ascii_digits(num) {
            continue;
        }
        let Some(title) = rest.strip_suffix("**") else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        let Some(url) = pair[1].strip_prefix("   ") else {
            continue;
        };
        if (url.starts_with("http://") || url.starts_with("https://")) && !url.chars().any(char::is_whitespace) {
            hits.push(json!({ "title": title, "url": url }));
        }
    }
    hits
}

fn parse_ask_answers(text: &str, data: &Map<String, Value>) -> Option<Value> {
    if !text.ends_with("Every choice above was selected by the person answering.") {
        return None;
    }
    let questions = data.get("questions").and_then(Value::as_array)?;
    let mut answers = Map::new();
    for (idx, q) in questions.iter().enumerate() {
        let Some(obj) = q.as_object() else {
            continue;
        };
        let Some(label) = obj.get("question").and_then(Value::as_str) else {
            continue;
        };
        let id = nonempty_str(obj.get("id"))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("q{}", idx + 1));
        let prefix = format!("- {id}: {label} -> ");
        for line in text.lines() {
            if let Some(answer) = line.strip_prefix(&prefix) {
                answers.insert(label.to_owned(), Value::String(answer.to_owned()));
            }
        }
    }
    if !answers.is_empty() && answers.len() == questions.len() {
        let mut updated = data.clone();
        updated.insert("answers".to_owned(), Value::Object(answers));
        return Some(Value::Object(updated));
    }
    None
}

fn parse_trailing_exit_code(text: &str) -> Option<u64> {
    let (_, digits) = text.rsplit_once("\n\nExit code: ")?;
    if digits.is_empty() || digits.len() > 9 || !is_ascii_digits(digits) {
        return None;
    }
    let Ok(code) = digits.parse::<u64>() else {
        return None;
    };
    Some(code)
}

fn is_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn nonempty_str(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}
