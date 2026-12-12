//! Sharpshooter friction-gated delta extraction from main-session user prompts.

use crate::config::{ModelRole, SharpshooterConfig};
use crate::memory_backends::llm;
use crate::memory_backends::redact::{redact_memory_secrets, strip_fenced_code_blocks};
use crate::message::ToolDefinition;
use crate::provider::Provider;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    ArchitectureDecision,
    ProductDecision,
    StyleDecision,
    Constraint,
    RejectedApproach,
    Correction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaSource {
    ExplicitUser,
    ContextualResolution,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrictionFlags {
    #[serde(default)]
    pub corrective: bool,
    #[serde(default)]
    pub regression: bool,
    #[serde(default)]
    pub subtle: bool,
}

/// One extracted decision delta verified against verbatim user prompt evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharpshooterDelta {
    pub kind: DeltaKind,
    pub statement: String,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "rejectedAlternative")]
    pub rejected_alternative: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub source: DeltaSource,
    pub evidence: String,
    #[serde(default)]
    pub friction: FrictionFlags,
    #[serde(default)]
    pub created_at: String,
}

const EXTRACT_SYSTEM_PROMPT: &str = r#"You extract durable project-level decisions, constraints, corrections, and rejected approaches from the CURRENT user message only.

Rules:
- Only record decisions backed by an exact verbatim substring (`evidence`) copied directly from the CURRENT user message.
- Reference context (previous user and assistant messages) is ONLY for resolving pronouns or context; NEVER extract evidence from reference context.
- Classify `kind` as one of: `architecture_decision`, `product_decision`, `style_decision`, `constraint`, `rejected_approach`, `correction`.
- Mark `friction` flags honestly:
  - `corrective`: the user corrected the assistant or redirected an unwanted approach.
  - `regression`: forgetting this decision would break an invariant or reintroduce a bug/bad pattern.
  - `subtle`: the constraint is non-obvious and unlikely to be inferred from reading a few files.
- If the message contains no durable project decisions, call `record_deltas` with an empty `deltas` array."#;

pub fn record_deltas_tool_definition() -> ToolDefinition {
    ToolDefinition::new(
        "record_deltas",
        "Record verified project-level decision deltas extracted from the current user prompt.",
        json!({
            "type": "object",
            "properties": {
                "deltas": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": [
                                    "architecture_decision",
                                    "product_decision",
                                    "style_decision",
                                    "constraint",
                                    "rejected_approach",
                                    "correction"
                                ]
                            },
                            "statement": { "type": "string" },
                            "rejectedAlternative": { "type": "string" },
                            "rationale": { "type": "string" },
                            "source": {
                                "type": "string",
                                "enum": ["explicit_user", "contextual_resolution"]
                            },
                            "evidence": { "type": "string" },
                            "friction": {
                                "type": "object",
                                "properties": {
                                    "corrective": { "type": "boolean" },
                                    "regression": { "type": "boolean" },
                                    "subtle": { "type": "boolean" }
                                }
                            }
                        },
                        "required": ["kind", "statement", "source", "evidence", "friction"]
                    }
                }
            },
            "required": ["deltas"]
        }),
    )
}

/// Gate whether a prompt qualifies for Sharpshooter delta extraction.
pub fn prompt_qualifies(prompt: &str, config: &SharpshooterConfig) -> bool {
    let trimmed = prompt.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return false;
    }
    trimmed.chars().count() >= config.effective_min_prompt_length()
}

pub fn build_extract_input(
    current_prompt: &str,
    previous_user: Option<&str>,
    previous_assistant: Option<&str>,
) -> String {
    let mut out = String::new();
    if let Some(prev_u) = previous_user.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("<reference_previous_user>\n");
        out.push_str(&truncate_chars(prev_u, 400));
        out.push_str("\n</reference_previous_user>\n\n");
    }
    if let Some(prev_a) = previous_assistant.map(str::trim).filter(|s| !s.is_empty()) {
        let stripped = strip_fenced_code_blocks(prev_a);
        out.push_str("<reference_previous_assistant>\n");
        out.push_str(&truncate_chars(stripped.trim(), 800));
        out.push_str("\n</reference_previous_assistant>\n\n");
    }
    out.push_str("<current_user_prompt>\n");
    out.push_str(current_prompt);
    out.push_str("\n</current_user_prompt>");
    out
}

/// Host-side evidence verification gate and secret redaction.
///
/// Rejects any delta whose `evidence` is empty or is NOT an exact verbatim
/// substring of `current_prompt`.
pub fn filter_and_redact_deltas(raw_value: &serde_json::Value, current_prompt: &str) -> Vec<SharpshooterDelta> {
    let Some(items) = raw_value.get("deltas").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let now = crate::memory_backends::bank::now_rfc3339();
    let mut accepted = Vec::new();
    for item in items {
        let Ok(mut delta) = serde_json::from_value::<SharpshooterDelta>(item.clone()) else {
            continue;
        };
        let evidence_trimmed = delta.evidence.trim();
        let statement_trimmed = delta.statement.trim();
        if evidence_trimmed.is_empty() || statement_trimmed.is_empty() {
            continue;
        }
        // Strict host verification gate: evidence MUST exist verbatim in the current prompt.
        if !current_prompt.contains(evidence_trimmed) {
            continue;
        }
        delta.statement = redact_memory_secrets(statement_trimmed);
        delta.evidence = redact_memory_secrets(evidence_trimmed);
        delta.rejected_alternative = delta
            .rejected_alternative
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(redact_memory_secrets);
        delta.rationale = delta
            .rationale
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(redact_memory_secrets);
        if delta.created_at.is_empty() {
            delta.created_at = now.clone();
        }
        accepted.push(delta);
    }
    accepted
}

/// Extract verified deltas using the active provider fork.
pub async fn extract_deltas(
    config: &SharpshooterConfig,
    current_prompt: &str,
    previous_user: Option<&str>,
    previous_assistant: Option<&str>,
) -> Result<Vec<SharpshooterDelta>> {
    if !prompt_qualifies(current_prompt, config) {
        return Ok(Vec::new());
    }
    let input = build_extract_input(current_prompt, previous_user, previous_assistant);
    let raw = llm::complete_tool_json(
        config.model.as_deref(),
        ModelRole::Aux,
        EXTRACT_SYSTEM_PROMPT,
        &input,
        record_deltas_tool_definition(),
    )
    .await?;
    Ok(filter_and_redact_deltas(&raw, current_prompt))
}

/// Extract verified deltas using an explicit provider instance.
pub async fn extract_deltas_with_provider(
    provider: &Arc<dyn Provider>,
    config: &SharpshooterConfig,
    current_prompt: &str,
    previous_user: Option<&str>,
    previous_assistant: Option<&str>,
) -> Result<Vec<SharpshooterDelta>> {
    if !prompt_qualifies(current_prompt, config) {
        return Ok(Vec::new());
    }
    let input = build_extract_input(current_prompt, previous_user, previous_assistant);
    let raw =
        llm::complete_tool_json_with_provider(provider, EXTRACT_SYSTEM_PROMPT, &input, record_deltas_tool_definition())
            .await?;
    Ok(filter_and_redact_deltas(&raw, current_prompt))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}...", &text[..idx]),
        None => text.to_string(),
    }
}
