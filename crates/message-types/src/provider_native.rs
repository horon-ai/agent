//! Provider-native (server-side) tool items.
//!
//! Some providers run tools on their own side, for example Anthropic's
//! `web_search` server tool or the OpenAI Responses `web_search` tool. Their
//! output comes back as opaque, provider-specific blocks (`server_tool_use`,
//! `web_search_tool_result`, `web_search_call`) that often carry encrypted
//! payloads which must be replayed **unmodified** on later turns.
//!
//! horon-agent stores these verbatim as [`crate::ContentBlock::ProviderNative`] and
//! only the provider that produced them replays them. This module turns the raw
//! items into a small, provider-agnostic description for transcript display.

use serde_json::Value;

/// Provider tag used for Anthropic Messages API server tool blocks.
pub const PROVIDER_NATIVE_ANTHROPIC: &str = "anthropic";
/// Provider tag used for OpenAI Responses API hosted tool items.
pub const PROVIDER_NATIVE_OPENAI: &str = "openai";
/// Display name for provider-native web search calls.
pub const PROVIDER_NATIVE_WEB_SEARCH_TOOL: &str = "web_search";

/// Name of horon-agent's built-in local search tool, which provider-native search
/// replaces.
pub const LOCAL_WEBSEARCH_TOOL: &str = "web_search";
/// Description of horon-agent's built-in local search tool. Provider-native search
/// only replaces the built-in: an SDK custom tool that reuses the `web_search`
/// name (to route search through the app's own callback) keeps its definition
/// and is never swapped for hosted search.
pub const LOCAL_WEBSEARCH_DESCRIPTION: &str = "Search the web.";

/// True when `tool` is horon-agent's built-in local `web_search` tool, as opposed to
/// an SDK custom tool with the same name.
pub fn is_builtin_local_websearch(tool: &crate::ToolDefinition) -> bool {
    tool.name == LOCAL_WEBSEARCH_TOOL && tool.description == LOCAL_WEBSEARCH_DESCRIPTION
}

/// Anthropic content block types that belong to server tools and must be
/// stored and replayed verbatim.
pub const ANTHROPIC_SERVER_TOOL_BLOCK_TYPES: &[&str] = &["server_tool_use", "web_search_tool_result"];

/// Maximum number of search results listed in a transcript summary.
const MAX_DISPLAY_RESULTS: usize = 10;

/// Provider-agnostic view of a provider-native tool item.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderNativeDisplay {
    /// Tool call id shared by the call and its result.
    pub id: String,
    /// Display tool name, e.g. `web_search`.
    pub name: String,
    /// Tool input when this item starts a call.
    pub input: Option<Value>,
    /// Human-readable result when this item completes a call.
    pub output: Option<String>,
    /// True when the provider reported a failed call.
    pub is_error: bool,
}

/// True when `block_type` is an Anthropic server tool block horon-agent must keep.
pub fn is_anthropic_server_tool_block(block_type: &str) -> bool {
    ANTHROPIC_SERVER_TOOL_BLOCK_TYPES.contains(&block_type)
}

/// True when a tool call id belongs to a provider-executed tool (Anthropic
/// `srvtoolu_*`, OpenAI `ws_*`). Such rows are streamed mid-response, so a
/// retry rollback must discard them along with the attempt's text.
pub fn is_provider_native_tool_id(id: &str) -> bool {
    id.starts_with("srvtoolu_") || id.starts_with("ws_")
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Describe a provider-native item for display. Returns `None` for items that
/// have nothing user-visible.
pub fn provider_native_display(provider: &str, item: &Value) -> Option<ProviderNativeDisplay> {
    match (provider, str_field(item, "type")?) {
        (PROVIDER_NATIVE_ANTHROPIC, "server_tool_use") => Some(ProviderNativeDisplay {
            id: str_field(item, "id")?.to_string(),
            name: str_field(item, "name")
                .unwrap_or(PROVIDER_NATIVE_WEB_SEARCH_TOOL)
                .to_string(),
            input: Some(item.get("input").cloned().unwrap_or(Value::Null)),
            output: None,
            is_error: false,
        }),
        (PROVIDER_NATIVE_ANTHROPIC, "web_search_tool_result") => {
            let id = str_field(item, "tool_use_id")?.to_string();
            let content = item.get("content").unwrap_or(&Value::Null);
            let (output, is_error) = match content {
                Value::Array(results) => (format_results(results.iter()), false),
                other => {
                    let code = str_field(other, "error_code").unwrap_or("unknown_error");
                    (format!("Web search failed: {code}"), true)
                }
            };
            Some(ProviderNativeDisplay {
                id,
                name: PROVIDER_NATIVE_WEB_SEARCH_TOOL.to_string(),
                input: None,
                output: Some(output),
                is_error,
            })
        }
        (PROVIDER_NATIVE_OPENAI, "web_search_call") => {
            let action = item.get("action").unwrap_or(&Value::Null);
            let query = str_field(action, "query")
                .map(str::to_string)
                .or_else(|| {
                    action
                        .get("queries")
                        .and_then(Value::as_array)
                        .map(|queries| queries.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                })
                .or_else(|| str_field(action, "url").map(str::to_string))
                .unwrap_or_default();
            let status = str_field(item, "status").unwrap_or("completed");
            let is_error = status == "failed";
            let mut output = if is_error {
                "Web search failed".to_string()
            } else {
                match str_field(action, "type") {
                    Some("open_page") => format!("Opened page: {query}"),
                    Some("find_in_page") | Some("find") => format!("Searched page: {query}"),
                    _ => format!("Searched: {query}"),
                }
            };
            if let Some(sources) = action.get("sources").and_then(Value::as_array)
                && !sources.is_empty()
            {
                output.push_str("\n\n");
                output.push_str(&format_results(sources.iter()));
            }
            Some(ProviderNativeDisplay {
                id: str_field(item, "id").unwrap_or_default().to_string(),
                name: PROVIDER_NATIVE_WEB_SEARCH_TOOL.to_string(),
                input: Some(serde_json::json!({ "query": query })),
                output: Some(output),
                is_error,
            })
        }
        _ => None,
    }
}

/// Plain-text stand-in for a provider-native item, used when the item cannot be
/// replayed natively (different provider, or the server tool is no longer
/// attached to the request). Keeps what the model learned without sending
/// provider-specific blocks another backend would reject. Returns `None` for
/// items that carry nothing worth keeping (e.g. a bare call start).
/// `call_input` is the input of the matching call start, for result items
/// that do not repeat the query themselves.
pub fn provider_native_text_fallback(provider: &str, item: &Value, call_input: Option<&Value>) -> Option<String> {
    let display = provider_native_display(provider, item)?;
    let output = display.output?;
    let query = display
        .input
        .as_ref()
        .or(call_input)
        .and_then(|input| str_field(input, "query"))
        .filter(|query| !query.is_empty());
    // Only titles/URLs survive; say so, or the model may mistake the list for
    // the full results it originally read and "correct" its earlier answer.
    const NOTE: &str = "(summary of an earlier provider-side search; page contents are no longer available)";
    Some(match query {
        Some(query) => format!("[{} for \"{query}\"] {NOTE}\n{output}", display.name),
        None => format!("[{} results] {NOTE}\n{output}", display.name),
    })
}

/// A provider-native tool call as seen by display consumers.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderNativeToolEvent {
    /// The provider started running a tool.
    Started { id: String, name: String, input: Value },
    /// The provider finished running a tool. `input` is filled from the
    /// matching start when the result item does not carry it.
    Completed {
        id: String,
        name: String,
        input: Value,
        output: String,
        is_error: bool,
    },
}

/// Pairs provider-native call starts with their results so consumers can
/// render one tool row per call, the same way they render local tools.
#[derive(Debug, Default)]
pub struct ProviderNativeTracker {
    started: std::collections::HashMap<String, (String, Value)>,
}

impl ProviderNativeTracker {
    /// Observe one item and describe what happened, if anything.
    pub fn observe(&mut self, provider: &str, item: &Value) -> Option<ProviderNativeToolEvent> {
        let display = provider_native_display(provider, item)?;
        match display.output {
            None => {
                let input = display.input.unwrap_or(Value::Null);
                self.started
                    .insert(display.id.clone(), (display.name.clone(), input.clone()));
                Some(ProviderNativeToolEvent::Started {
                    id: display.id,
                    name: display.name,
                    input,
                })
            }
            Some(output) => {
                let (name, started_input) = self
                    .started
                    .remove(&display.id)
                    .unwrap_or_else(|| (display.name.clone(), Value::Null));
                Some(ProviderNativeToolEvent::Completed {
                    id: display.id,
                    name,
                    input: display.input.unwrap_or(started_input),
                    output,
                    is_error: display.is_error,
                })
            }
        }
    }

    /// True when `id` was started but has not completed yet.
    pub fn is_started(&self, id: &str) -> bool {
        self.started.contains_key(id)
    }

    /// Forget all in-flight calls (for stream retry rollbacks).
    pub fn clear(&mut self) {
        self.started.clear();
    }
}

/// Collects provider-native items streamed during one assistant response,
/// remembering where each landed among the streamed text and tool calls.
/// Splicing them back in arrival order matters: Anthropic signs a thinking block
/// over everything before it and rejects a turn whose blocks moved, a paused
/// (`pause_turn`) turn is resent exactly as produced, and citations reference
/// text after the results.
#[derive(Debug, Default, Clone)]
pub struct ProviderNativeItems {
    /// (byte offset into the response text at arrival, what arrived)
    arrivals: Vec<(usize, Arrival)>,
}

#[derive(Debug, Clone)]
enum Arrival {
    Item {
        provider: String,
        item: Value,
    },
    /// The next completed tool call of the response.
    Call,
}

impl ProviderNativeItems {
    /// Record an item that arrived after `text_len` bytes of response text.
    pub fn push(&mut self, text_len: usize, provider: String, item: Value) {
        self.arrivals.push((text_len, Arrival::Item { provider, item }));
    }

    /// Record that a tool call completed after `text_len` bytes of response text.
    pub fn mark_call(&mut self, text_len: usize) {
        self.arrivals.push((text_len, Arrival::Call));
    }

    fn items(&self) -> impl Iterator<Item = (usize, &str, &Value)> {
        self.arrivals.iter().filter_map(|(offset, arrival)| match arrival {
            Arrival::Item { provider, item } => Some((*offset, provider.as_str(), item)),
            Arrival::Call => None,
        })
    }

    pub fn clear(&mut self) {
        self.arrivals.clear();
    }

    /// Correct trailing text without moving native items to stale byte offsets.
    /// A native item inside the replaced message is an ambiguous boundary, so
    /// leave that unexpected snapshot untouched rather than reorder replay.
    pub fn replace_text_suffix(&mut self, text: &mut String, old: &str, new: &str) -> bool {
        let Some(start) = text.len().checked_sub(old.len()) else {
            return false;
        };
        let end = text.len();
        if self.items().any(|(offset, _, _)| offset > start && offset < end) {
            return false;
        }
        if crate::replace_text_suffix(text, old, new).is_none() {
            return false;
        }
        for (offset, _) in &mut self.arrivals {
            if *offset >= end {
                *offset = text.len();
            }
        }
        true
    }

    /// Input of the recorded call start with this id, for rendering its result.
    pub fn call_input(&self, id: &str) -> Value {
        self.items()
            .filter_map(|(_, provider, item)| provider_native_display(provider, item))
            .find(|display| display.id == id && display.output.is_none())
            .and_then(|display| display.input)
            .unwrap_or(Value::Null)
    }

    /// The content of the assistant message this response produced.
    ///
    /// With recorded items, text, items and `calls` stand in arrival order; a
    /// call nothing marked goes to the end. Without any, the text comes first
    /// and the calls last. `reasoning` always goes right before the first call.
    /// Blank text is left out: it says nothing, and the Messages API rejects it.
    pub fn assistant_blocks(
        &self,
        text: &str,
        reasoning: Vec<crate::ContentBlock>,
        calls: impl IntoIterator<Item = crate::ContentBlock>,
    ) -> Vec<crate::ContentBlock> {
        let mut blocks = Vec::new();
        let mut cursor = 0usize;
        let push_text = |blocks: &mut Vec<crate::ContentBlock>, segment: &str| {
            if !segment.trim().is_empty() {
                blocks.push(crate::ContentBlock::Text {
                    text: segment.to_string(),
                    cache_control: None,
                });
            }
        };
        let mut calls = calls.into_iter();
        let mut first_call = None;
        if self.items().next().is_some() {
            for (offset, arrival) in &self.arrivals {
                let mut at = (*offset).clamp(cursor, text.len());
                while !text.is_char_boundary(at) {
                    at += 1;
                }
                push_text(&mut blocks, &text[cursor..at]);
                cursor = at;
                match arrival {
                    Arrival::Item { provider, item } => blocks.push(crate::ContentBlock::ProviderNative {
                        provider: provider.clone(),
                        item: item.clone(),
                    }),
                    Arrival::Call => {
                        if let Some(call) = calls.next() {
                            first_call.get_or_insert(blocks.len());
                            blocks.push(call);
                        }
                    }
                }
            }
        }
        push_text(&mut blocks, &text[cursor..]);
        let before_calls = first_call.unwrap_or(blocks.len());
        blocks.splice(before_calls..before_calls, reasoning);
        blocks.extend(calls);
        blocks
    }
}

fn format_results<'a>(results: impl Iterator<Item = &'a Value>) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut total = 0usize;
    for result in results {
        total += 1;
        if count >= MAX_DISPLAY_RESULTS {
            continue;
        }
        let Some(url) = str_field(result, "url") else {
            continue;
        };
        count += 1;
        let title = str_field(result, "title").filter(|title| !title.trim().is_empty());
        match title {
            Some(title) => out.push_str(&format!("{count}. {title}\n   {url}\n")),
            None => out.push_str(&format!("{count}. {url}\n")),
        }
    }
    if count == 0 {
        return "No results".to_string();
    }
    if total > count {
        out.push_str(&format!("... and {} more\n", total - count));
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContentBlock;

    fn thinking(name: &str) -> Value {
        serde_json::json!({"type": "thinking", "thinking": name, "signature": name})
    }

    /// The endpoint signs each thinking block over the blocks before it, so a
    /// response that thinks between two calls has to be stored in that order.
    #[test]
    fn a_response_keeps_the_order_it_arrived_in() {
        let mut items = ProviderNativeItems::default();
        items.push(0, "claude".into(), thinking("one"));
        let text = "Reading both.\n\n";
        items.mark_call(text.len());
        items.push(text.len(), "claude".into(), thinking("two"));
        items.mark_call(text.len());

        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            input: Value::Null,
            thought_signature: None,
        };
        let trace = ContentBlock::ReasoningTrace { text: "shown".into() };
        let order = |blocks: Vec<ContentBlock>| -> Vec<String> {
            blocks
                .iter()
                .map(|block| match block {
                    ContentBlock::Text { text, .. } | ContentBlock::ReasoningTrace { text } => text.trim().into(),
                    ContentBlock::ToolUse { id, .. } => id.clone(),
                    ContentBlock::ProviderNative { item, .. } => item["signature"].as_str().unwrap_or("?").into(),
                    other => format!("{other:?}"),
                })
                .collect()
        };
        assert_eq!(
            order(items.assistant_blocks(text, vec![trace.clone()], [call("a"), call("b")])),
            ["one", "Reading both.", "shown", "a", "two", "b"]
        );

        items.clear();
        assert_eq!(
            order(items.assistant_blocks("\n\n", vec![trace], [call("a")])),
            ["shown", "a"],
            "blank text is not a block"
        );
    }
}
