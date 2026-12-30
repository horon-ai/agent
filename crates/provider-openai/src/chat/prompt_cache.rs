use super::{
    AnthropicCachePolicy, AnthropicCacheRetention, OFFICIAL_OPENAI_HOST, OpenAiCompatibleProvider, Ordering,
    PROMPT_CACHE_KEY_FIELD, PROMPT_CACHE_KEY_MAX_CHARS, PROMPT_CACHE_OPTIONS_FIELD, PROMPT_CACHE_RETENTION_FIELD,
    ProviderRequestContext, WireProtocol, base_url_host, supports_long_cache_retention,
};
use std::sync::Arc;

/// Prompt-cache policy a model supports through `prompt_cache_options`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptCacheOptions {
    /// Whether the request must carry its own breakpoints.
    pub mode: PromptCacheMode,
    /// Cache lifetime the model accepts.
    pub ttl: &'static str,
}

/// `prompt_cache_options.mode` on the OpenAI wires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptCacheMode {
    /// The server picks the boundary.
    Implicit,
    /// The request carries a `prompt_cache_breakpoint`.
    Explicit,
}

impl PromptCacheMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Implicit => "implicit",
            Self::Explicit => "explicit",
        }
    }
}

/// Resolves the `prompt_cache_options` policy for a model id.
pub type PromptCacheOptionsResolver = Arc<dyn Fn(&str) -> Option<PromptCacheOptions> + Send + Sync>;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

impl OpenAiCompatibleProvider {
    /// Add the prompt-cache fields this endpoint accepts.
    ///
    /// The key is the lineage identity itself, so a retry that rebuilds the
    /// body, swaps the tool catalog or drops a schema construct keeps the same
    /// cache slot. `prompt_cache_options` and its explicit breakpoints are sent
    /// only to the official OpenAI host, and the profile's `extra_body` is
    /// merged afterwards, so it still wins on every field.
    pub(super) fn apply_prompt_cache(&self, body: &mut Value, context: Option<&ProviderRequestContext>, model: &str) {
        let shared = &self.shared;
        if !matches!(shared.wire, WireProtocol::ChatCompletions | WireProtocol::Responses) {
            return;
        }
        let host = base_url_host(&shared.base_url);
        let key_enabled = shared
            .prompt_cache_key
            .unwrap_or_else(|| host.as_deref().is_some_and(host_accepts_prompt_cache_key));
        if key_enabled && let Some(scope) = context.and_then(cache_scope) {
            let key = prompt_cache_key(scope);
            if let Some(object) = body.as_object_mut() {
                object.insert(PROMPT_CACHE_KEY_FIELD.to_string(), Value::String(key));
            }
        }
        if host.as_deref() != Some(OFFICIAL_OPENAI_HOST) {
            return;
        }

        let options = shared.prompt_cache_options.as_ref().and_then(|resolve| resolve(model));
        let overridden = shared
            .extra_body
            .as_ref()
            .and_then(|extra| extra.get(PROMPT_CACHE_OPTIONS_FIELD));
        if let Some(object) = body.as_object_mut() {
            if let Some(retention) = shared
                .prompt_cache_retention
                .as_ref()
                .and_then(|resolve| resolve(model))
            {
                object.insert(PROMPT_CACHE_RETENTION_FIELD.to_string(), Value::String(retention));
            }
            if overridden.is_none()
                && let Some(options) = options
            {
                object.insert(
                    PROMPT_CACHE_OPTIONS_FIELD.to_string(),
                    json!({ "mode": options.mode.as_str(), "ttl": options.ttl }),
                );
            }
        }

        let explicit = match overridden {
            Some(overridden) => overridden.get("mode").and_then(Value::as_str) == Some("explicit"),
            None => options.is_some_and(|options| options.mode == PromptCacheMode::Explicit),
        };
        if explicit {
            match shared.wire {
                WireProtocol::ChatCompletions => mark_chat_prompt_cache_breakpoints(body),
                WireProtocol::Responses => mark_responses_prompt_cache_breakpoints(body),
                WireProtocol::AnthropicMessages | WireProtocol::GeminiGenerateContent => {}
            }
        }
    }

    /// The Anthropic breakpoint policy this request may use.
    ///
    /// A rejection only narrows what later requests send; it never widens a
    /// profile that asked for no caching.
    pub(super) fn anthropic_cache_policy(&self, model: &str) -> AnthropicCachePolicy {
        let shared = &self.shared;
        let state = &shared.anthropic_state;
        if matches!(shared.anthropic_cache_retention, AnthropicCacheRetention::Off)
            || state.drop_breakpoints.load(Ordering::Acquire)
        {
            return AnthropicCachePolicy::default();
        }
        let ttl = matches!(shared.anthropic_cache_retention, AnthropicCacheRetention::Long)
            && !state.drop_options.load(Ordering::Acquire)
            && supports_long_cache_retention(model);
        AnthropicCachePolicy {
            enabled: true,
            ttl: ttl.then_some("1h"),
        }
    }
}

/// Whether a host is documented to understand `prompt_cache_key`.
fn host_accepts_prompt_cache_key(host: &str) -> bool {
    matches!(host, OFFICIAL_OPENAI_HOST | "openrouter.ai")
}

/// The cache scope a request shares with the rest of its lineage.
fn cache_scope(context: &ProviderRequestContext) -> Option<&str> {
    context
        .cache_root_id
        .as_deref()
        .or(context.session_id.as_deref())
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
}

/// The key for one request's cache slot.
///
/// The lineage identity is sent unchanged because every request in one lineage
/// must land on one slot and a retry must never derive a new one. A value
/// longer than the documented limit is hashed so the wire field stays bounded
/// without changing from turn to turn.
fn prompt_cache_key(scope: &str) -> String {
    let scope = scope.trim();
    if scope.encode_utf16().count() <= PROMPT_CACHE_KEY_MAX_CHARS {
        return scope.to_string();
    }
    let digest = Sha256::digest(scope.as_bytes());
    let mut key = format!("pc_{digest:x}");
    key.truncate(35);
    key
}

/// Mark the ends of the leading instructions and each user/tool-output run on a
/// Chat Completions body. Explicit mode reads a cached prefix only at a marker
/// the request itself carries, so the placement depends on the messages alone
/// and replayed history keeps the same markers.
fn mark_chat_prompt_cache_breakpoints(body: &mut Value) {
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        mark_boundaries(messages, "text");
    }
}

fn mark_responses_prompt_cache_breakpoints(body: &mut Value) {
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        mark_boundaries(items, "input_text");
    }
}

fn mark_boundaries(items: &mut [Value], text_type: &str) {
    let mut start = 0;
    while start < items.len() {
        let Some(kind) = prompt_cache_boundary(&items[start]) else {
            start += 1;
            continue;
        };
        let mut end = start + 1;
        if kind != "user" {
            while end < items.len() && prompt_cache_boundary(&items[end]) == Some(kind) {
                end += 1;
            }
        }
        if kind != "instructions" || start == 0 {
            for item in items[start..end].iter_mut().rev() {
                let field = if item.get("output").is_some() {
                    "output"
                } else {
                    "content"
                };
                if mark_content_field(item, field, text_type) {
                    break;
                }
            }
        }
        start = end;
    }
}

fn prompt_cache_boundary(item: &Value) -> Option<&'static str> {
    if matches!(
        item["type"].as_str(),
        Some("function_call_output" | "custom_tool_call_output")
    ) {
        return Some("output");
    }
    match item["role"].as_str() {
        Some("system" | "developer") => Some("instructions"),
        Some("user") => Some("user"),
        Some("tool") => Some("output"),
        _ => None,
    }
}
fn mark_content_field(message: &mut Value, field: &str, text_type: &str) -> bool {
    let Some(object) = message.as_object_mut() else {
        return false;
    };
    if let Some(Value::String(text)) = object.get_mut(field) {
        if text.is_empty() {
            return false;
        }
        let text = std::mem::take(text);
        object.insert(
            field.to_string(),
            json!([{
                "type": text_type,
                "text": text,
                "prompt_cache_breakpoint": { "mode": "explicit" },
            }]),
        );
        return true;
    }
    let Some(Value::Array(blocks)) = object.get_mut(field) else {
        return false;
    };
    mark_last_cacheable_block(blocks)
}

fn mark_last_cacheable_block(blocks: &mut [Value]) -> bool {
    for block in blocks.iter_mut().rev() {
        let Some(object) = block.as_object_mut() else {
            continue;
        };
        if object.contains_key("prompt_cache_breakpoint") {
            return false;
        }
        let cacheable = matches!(
            object.get("type").and_then(Value::as_str),
            Some(
                "text" | "input_text" | "output_text" | "image_url" | "input_image" | "input_file" | "file" | "refusal"
            )
        );
        if cacheable {
            object.insert("prompt_cache_breakpoint".to_string(), json!({ "mode": "explicit" }));
            return true;
        }
    }
    false
}
