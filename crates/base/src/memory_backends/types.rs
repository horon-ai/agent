//! Shared request/response types for pluggable memory backends.

use crate::config::MemoryBackendKind;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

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
        self.effective_backend_for_dir(config, self.working_dir.as_deref().map(Path::new))
    }

    /// The active backend, with a working directory for the trusted project override.
    ///
    /// A repository may pin `[memory] backend` in `.horon/memory.toml`; the file is applied
    /// only when the workspace trust store holds a decision for its exact bytes, so an
    /// untrusted checkout or an edited file changes nothing. Precedence follows omp's layers:
    /// a session off switch or `/memory backend` override wins, then an environment selection,
    /// then the project file, then the user's config and defaults. Protocol sessions keep the
    /// opt-in rule, so a project backend cannot turn memory on for an RPC or ACP client that
    /// did not ask for it.
    pub fn effective_backend_for_dir(
        &self,
        config: &crate::config::Config,
        working_dir: Option<&Path>,
    ) -> MemoryBackendKind {
        if !self.memory_enabled {
            return MemoryBackendKind::Off;
        }
        if let Some(kind) = self.backend_override {
            return kind;
        }
        let explicit_env = crate::config::memory_backend_env_selected();
        if self.is_protocol_mode && !config.memory.protocol_enabled && !explicit_env {
            return MemoryBackendKind::Off;
        }
        if !explicit_env
            && let Some(dir) = working_dir
            && let Some(kind) = project_backend(dir)
        {
            return kind;
        }
        config.effective_memory_backend(self.is_protocol_mode, self.memory_enabled, self.backend_override)
    }
}

/// The `[memory]` table a trusted project file may carry.
///
/// Unknown keys are refused on purpose: a repository cannot define a Hindsight address, a
/// token, or an outbox path, so only the backend choice travels with the checkout.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectMemoryFile {
    #[serde(default)]
    memory: ProjectMemorySection,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectMemorySection {
    #[serde(default)]
    backend: Option<MemoryBackendKind>,
}

/// The backend a trusted `.horon/memory.toml` selects, or `None`.
fn project_backend(working_dir: &Path) -> Option<MemoryBackendKind> {
    let path = working_dir.join(crate::workspace_trust::PROJECT_MEMORY_SURFACE);
    if !path.is_file() {
        return None;
    }
    let bytes =
        crate::workspace_trust::trusted_project_file(working_dir, crate::workspace_trust::PROJECT_MEMORY_SURFACE)?;
    match parse_project_memory(&bytes) {
        Ok(kind) => kind,
        Err(error) => {
            warn_invalid_project_memory(&path, &format!("{error:#}"));
            None
        }
    }
}

/// Parse one project memory file, keeping the cause for the one warning.
fn parse_project_memory(bytes: &[u8]) -> anyhow::Result<Option<MemoryBackendKind>> {
    let text = std::str::from_utf8(bytes).context("not UTF-8")?;
    let file: ProjectMemoryFile = toml::from_str(text).context("not valid TOML")?;
    Ok(file.memory.backend)
}

/// Report a trusted project memory file that could not be used, once per path.
///
/// The resolver runs repeatedly, so the warning is deduplicated rather than
/// repeated on every turn; the file stays ignored until the workspace is
/// trusted again for its new bytes.
fn warn_invalid_project_memory(path: &Path, reason: &str) {
    static WARNED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
    let first = match WARNED.lock() {
        Ok(mut warned) => warned.insert(path.to_path_buf()),
        Err(poisoned) => poisoned.into_inner().insert(path.to_path_buf()),
    };
    if first {
        crate::logging::warn(&format!("memory: ignoring {}: {reason}", path.display()));
    }
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;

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
