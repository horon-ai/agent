//! Provider-native LLM completion and structured tool-call helpers for memory backends.
//!
//! Resolves `ModelRole::Aux` (omp's `smol`), `ModelRole::Default`, `ModelRole::Judge`,
//! or explicit model overrides on the active provider fork, plus optional remote
//! OpenAI-compatible chat completions for `mnemopi.llm_mode = "remote"`.

use crate::config::{ModelRole, ModelRoles, resolve_role_model};
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::Provider;
use anyhow::{Context, Result, anyhow};
use futures::StreamExt;
use horon_agent_provider_core::SimpleCompletionUsage;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Resolve a role/model specification to a forked active provider.
pub fn resolve_provider_for_memory(
    explicit_model: Option<&str>,
    fallback_role: ModelRole,
) -> Result<(Arc<dyn Provider>, String)> {
    let provider = crate::provider::active_provider_fork()
        .filter(|p| p.unavailable_reason().is_none())
        .ok_or_else(|| anyhow!("No active provider available for memory LLM call"))?;
    let selected = select_model_name(&provider, explicit_model, fallback_role);
    if !selected.is_empty()
        && selected != provider.model()
        && let Err(err) = provider.set_model(&selected)
    {
        crate::logging::debug(&format!(
            "memory_backends::llm: could not switch model to `{selected}`: {err}"
        ));
    }
    let resolved_model = provider.model();
    Ok((provider, resolved_model))
}

fn select_model_name(provider: &Arc<dyn Provider>, explicit_model: Option<&str>, fallback_role: ModelRole) -> String {
    let role_override = explicit_model.map(str::trim).filter(|m| !m.is_empty());
    let effective_role = match role_override {
        Some(spec) if spec.eq_ignore_ascii_case("smol") || spec.eq_ignore_ascii_case("aux") => ModelRole::Aux,
        Some(spec) if spec.eq_ignore_ascii_case("default") => ModelRole::Default,
        Some(spec) if spec.eq_ignore_ascii_case("judge") => ModelRole::Judge,
        Some(spec) if spec.eq_ignore_ascii_case("plan") => ModelRole::Plan,
        Some(explicit) => return explicit.to_string(),
        None => fallback_role,
    };

    let config = crate::config::config();
    let profile = config
        .provider
        .default_provider
        .as_deref()
        .and_then(|name| config.providers.get(name));
    let empty_roles = ModelRoles::default();
    let roles = profile.map(|p| &p.model_roles.roles).unwrap_or(&empty_roles);
    let profile_default = profile.and_then(|p| p.default_model.as_deref());
    let current = provider.model();
    let provider_default = (!current.is_empty())
        .then_some(current.as_str())
        .or(config.provider.default_model.as_deref());

    resolve_role_model(effective_role, None, roles, profile_default, provider_default).unwrap_or(current)
}

/// Run a text completion on the active provider fork.
pub async fn complete_text(
    explicit_model: Option<&str>,
    fallback_role: ModelRole,
    system: &str,
    user_prompt: &str,
) -> Result<String> {
    let (provider, _) = resolve_provider_for_memory(explicit_model, fallback_role)?;
    complete_text_with_provider(&provider, system, user_prompt).await
}

/// Run a text completion on a caller-supplied provider.
pub async fn complete_text_with_provider(
    provider: &Arc<dyn Provider>,
    system: &str,
    user_prompt: &str,
) -> Result<String> {
    let (text, usage) = provider
        .complete_simple_with_usage(user_prompt, system)
        .await
        .context("Memory text completion failed")?;
    crate::side_usage::record(provider.as_ref(), &usage);
    Ok(text)
}

/// Execute a single structured tool call against a provider, falling back to JSON extraction
/// from streamed assistant text if the provider emits plain JSON instead of a native tool call.
pub async fn complete_tool_json(
    explicit_model: Option<&str>,
    fallback_role: ModelRole,
    system: &str,
    user_prompt: &str,
    tool: ToolDefinition,
) -> Result<Value> {
    let (provider, _) = resolve_provider_for_memory(explicit_model, fallback_role)?;
    complete_tool_json_with_provider(&provider, system, user_prompt, tool).await
}

/// Execute a single structured tool call against an explicit provider instance.
pub async fn complete_tool_json_with_provider(
    provider: &Arc<dyn Provider>,
    system: &str,
    user_prompt: &str,
    tool: ToolDefinition,
) -> Result<Value> {
    let messages = vec![Message::user(user_prompt)];
    let target_name = tool.name.clone();
    let tools = vec![tool];
    let mut stream = provider
        .complete(&messages, &tools, system, None)
        .await
        .context("Memory structured tool call failed")?;

    let mut active_tool_id: Option<String> = None;
    let mut matched_tool_id: Option<String> = None;
    let mut tool_args_by_id: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut unnamed_tool_args = String::new();
    let mut text_buf = String::new();
    let mut usage = SimpleCompletionUsage::default();

    while let Some(event) = stream.next().await {
        match event? {
            StreamEvent::ToolUseStart { id, name } => {
                active_tool_id = Some(id.clone());
                if name == target_name && matched_tool_id.is_none() {
                    matched_tool_id = Some(id);
                }
            }
            StreamEvent::ToolInputDelta(delta) => {
                if let Some(id) = active_tool_id.as_deref() {
                    tool_args_by_id.entry(id.to_string()).or_default().push_str(&delta);
                } else {
                    unnamed_tool_args.push_str(&delta);
                }
            }
            StreamEvent::ToolInputDeltaFor { id, delta } => {
                tool_args_by_id.entry(id).or_default().push_str(&delta);
            }
            StreamEvent::TextDelta(delta) => {
                text_buf.push_str(&delta);
            }
            StreamEvent::TextSuffixReplace { old_text, new_text } => {
                if let Some(stripped) = text_buf.strip_suffix(&old_text) {
                    text_buf = format!("{stripped}{new_text}");
                }
            }
            StreamEvent::TokenUsage {
                input_tokens,
                output_tokens,
                cache_read_input_tokens,
                cache_creation_input_tokens,
            } => usage.observe(
                input_tokens,
                output_tokens,
                cache_read_input_tokens,
                cache_creation_input_tokens,
            ),
            _ => {}
        }
    }
    crate::side_usage::record(provider.as_ref(), &usage);

    if let Some(id) = matched_tool_id
        && let Some(raw) = tool_args_by_id.get(&id)
        && !raw.trim().is_empty()
    {
        return serde_json::from_str::<Value>(raw)
            .or_else(|_| extract_json_value(raw))
            .with_context(|| format!("Failed to parse `{target_name}` tool arguments as JSON"));
    }

    if !unnamed_tool_args.trim().is_empty() {
        return serde_json::from_str::<Value>(&unnamed_tool_args)
            .or_else(|_| extract_json_value(&unnamed_tool_args))
            .with_context(|| format!("Failed to parse `{target_name}` tool arguments as JSON"));
    }

    if !text_buf.trim().is_empty() {
        return extract_json_value(&text_buf)
            .with_context(|| format!("Model answered `{target_name}` without valid JSON payload"));
    }

    Err(anyhow!("Model returned empty response for `{target_name}`"))
}

/// Extract a JSON object/array from raw text or a fenced ```json block.
pub fn extract_json_value(raw: &str) -> Result<Value> {
    horon_agent_provider_core::reply_json::extract(raw)
        .ok_or_else(|| anyhow!("Could not locate valid JSON in model response"))
}

/// Call a remote OpenAI-compatible `/chat/completions` endpoint (used by `mnemopi.llm_mode = "remote"`).
pub async fn complete_remote_openai_chat(
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    system: &str,
    user_prompt: &str,
    timeout_ms: u64,
) -> Result<String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let client = horon_agent_provider_core::http_tls::client_builder(&url)
        .timeout(Duration::from_millis(timeout_ms.max(1000)))
        .build()?;
    let mut req = client.post(&url).json(&json!({
        "model": model,
        "temperature": 0.0,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user_prompt }
        ]
    }));
    if let Some(token) = api_key.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("Remote memory LLM request to {url} failed"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_else(|_| String::new());
    if !status.is_success() {
        return Err(anyhow!("Remote memory LLM error ({status}): {body}"));
    }
    let parsed: Value = serde_json::from_str(&body).context("Invalid remote memory LLM JSON response")?;
    parsed["choices"][0]["message"]["content"]
        .as_str()
        .map(ToString::to_string)
        .ok_or_else(|| anyhow!("Remote memory LLM response missing choices[0].message.content"))
}

#[cfg(test)]
mod tests {
    use super::extract_json_value;
    use serde_json::json;

    #[test]
    fn json_is_found_in_a_fence_and_behind_a_sentence() {
        let object = Some(json!({"a": [1]}));
        for reply in [
            "{\"a\": [1]}",
            "```json\n{\"a\": [1]}\n```",
            "Sure:\n```\n{\"a\": [1]}\n```\nDone.",
            "The answer is {\"a\": [1]}.",
        ] {
            assert_eq!(extract_json_value(reply).ok(), object, "{reply}");
        }
        assert_eq!(extract_json_value("Ranked: [2, 1]").ok(), Some(json!([2, 1])));
        assert!(extract_json_value("no JSON {here}").is_err());
    }
}
