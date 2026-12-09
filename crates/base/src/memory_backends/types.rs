//! Shared request/response types for pluggable memory backends.

use crate::config::MemoryBackendKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Session metadata passed into pluggable memory backend operations.
#[derive(Debug, Clone)]
pub struct SessionMemoryContext {
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub working_dir: Option<String>,
    pub is_protocol_mode: bool,
    pub memory_enabled: bool,
    pub backend_override: Option<MemoryBackendKind>,
    pub ephemeral: bool,
}

impl SessionMemoryContext {
    pub fn is_subagent(&self) -> bool {
        self.parent_session_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
    }

    /// Root session identifier shared by a parent and its subagents.
    pub fn effective_session_id(&self) -> &str {
        self.parent_session_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or(&self.session_id)
    }

    pub fn effective_backend(&self, config: &crate::config::Config) -> MemoryBackendKind {
        config.effective_memory_backend(self.is_protocol_mode, self.memory_enabled, self.backend_override)
    }
}

/// One item passed to the `retain` tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetainItem {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub veracity: Option<String>,
}

/// One recalled memory entry returned by `recall`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallHit {
    pub id: String,
    pub kind: String,
    pub bank: String,
    pub content: String,
    pub preview: String,
    pub clipped: bool,
    pub score: f64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub veracity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Input parameters for a `memory_edit` operation.
#[derive(Debug, Clone, Copy)]
pub struct MemoryEditRequest<'a> {
    pub id: &'a str,
    pub op: &'a str,
    pub content: Option<&'a str>,
    pub tags: Option<&'a [String]>,
    pub veracity: Option<&'a str>,
    pub reason: Option<&'a str>,
}

/// Result of a `memory_edit` operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEditOutcome {
    pub id: String,
    pub op: String,
    pub status: String,
    pub message: String,
    #[serde(default)]
    pub affected_recalled_snapshot: bool,
}

/// Structured result for `/memory` subcommands.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryCommandReply {
    pub data: Value,
    pub message: String,
    /// When `true`, callers should refresh the session's cached prompt snapshot.
    #[serde(default)]
    pub refresh_prompt: bool,
}

impl MemoryCommandReply {
    pub fn ok(data: Value, message: impl Into<String>) -> Self {
        Self {
            data,
            message: message.into(),
            refresh_prompt: false,
        }
    }

    pub fn with_refresh(mut self) -> Self {
        self.refresh_prompt = true;
        self
    }
}

/// Preview cap for `mnemopi` recall results (`omp.sh/docs/memory` specifies 500 chars).
pub const MNEMOPI_RECALL_PREVIEW_CHARS: usize = 500;

/// Clip a memory body for `recall` previews while directing full reads to `memory://<id>`.
pub fn clip_recall_preview(id: &str, content: &str, max_chars: usize) -> (String, bool) {
    let total_chars = content.chars().count();
    if total_chars <= max_chars {
        return (content.to_string(), false);
    }
    let end_byte = content
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(content.len());
    let remaining = total_chars.saturating_sub(max_chars);
    (
        format!(
            "{} [...{remaining} chars clipped; read memory://{id} for full entry]",
            &content[..end_byte]
        ),
        true,
    )
}
