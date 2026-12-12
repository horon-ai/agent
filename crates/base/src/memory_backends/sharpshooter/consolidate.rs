//! Sharpshooter queue consolidation into `architecture.md`, `product.md`, and `style.md`.

use super::extract::SharpshooterDelta;
use crate::config::{ModelRole, SharpshooterConfig};
use crate::memory_backends::bank::{now_rfc3339, now_unix_secs, truncate_to_token_budget, write_atomic};
use crate::memory_backends::llm;
use crate::memory_backends::redact::redact_memory_secrets;
use crate::message::ToolDefinition;
use crate::provider::Provider;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const MAX_LINES_PER_FILE: usize = 120;
const STALE_LOCK_SECS: i64 = 600;
const PROJECT_DOCS_TOKEN_CAP: usize = 6000;
const BACKOFF_BASE_SECS: i64 = 60;
const BACKOFF_MAX_SECS: i64 = 6 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharpshooterState {
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "lastConsolidatedAt")]
    pub last_consolidated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_consolidated_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "lastResult")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "lastError")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_retry_unix: Option<i64>,
}

impl Default for SharpshooterState {
    fn default() -> Self {
        Self {
            v: 1,
            last_consolidated_at: None,
            last_consolidated_unix: None,
            last_result: None,
            last_error: None,
            consecutive_failures: 0,
            next_retry_unix: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConsolidationOutcome {
    pub ran: bool,
    pub skipped_reason: Option<String>,
    pub deltas_consumed: usize,
    pub files_written: usize,
}

#[derive(Debug, Deserialize)]
struct ReplaceMemoryFilesArgs {
    #[serde(default)]
    architecture: String,
    #[serde(default)]
    product: String,
    #[serde(default)]
    style: String,
}

const CONSOLIDATE_SYSTEM_PROMPT: &str = r#"You maintain three concise project decision memory files: `architecture.md`, `product.md`, and `style.md`.

Rules:
- Each file has a strict maximum of 120 lines.
- Apply the friction law: admit a delta ONLY if it prevents a regression, captures a subtle non-obvious constraint, or repeats across turns/sessions.
- Later deltas supersede earlier ones. When two deltas conflict, the newest user decision wins and the older statement is dropped, not kept alongside.
- Deduplicate against project documentation (`AGENTS.md` / `CLAUDE.md`) and merge superseded decisions cleanly rather than appending duplicates.
- Never store secrets, tokens, or temporary debugging notes.
- Return the complete updated contents of all three files in a single `replace_memory_files` tool call."#;

pub fn replace_memory_files_tool_definition() -> ToolDefinition {
    ToolDefinition::new(
        "replace_memory_files",
        "Atomically replace architecture.md, product.md, and style.md with consolidated decision memory.",
        json!({
            "type": "object",
            "properties": {
                "architecture": { "type": "string", "description": "Full contents of architecture.md (max 120 lines)" },
                "product": { "type": "string", "description": "Full contents of product.md (max 120 lines)" },
                "style": { "type": "string", "description": "Full contents of style.md (max 120 lines)" }
            },
            "required": ["architecture", "product", "style"]
        }),
    )
}

pub fn load_state(bank_dir: &Path) -> SharpshooterState {
    let path = bank_dir.join("state.json");
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|_| SharpshooterState::default()),
        Err(_) => SharpshooterState::default(),
    }
}

pub fn save_state(bank_dir: &Path, state: &SharpshooterState) -> Result<()> {
    let path = bank_dir.join("state.json");
    write_atomic(&path, &serde_json::to_string_pretty(state)?)
}

pub fn list_queued_files(bank_dir: &Path) -> Vec<(String, PathBuf, SharpshooterDelta)> {
    let queue_dir = bank_dir.join("queue");
    let Ok(sessions) = std::fs::read_dir(&queue_dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for session_entry in sessions.flatten() {
        let session_path = session_entry.path();
        if !session_path.is_dir() {
            continue;
        }
        let session_id = session_entry.file_name().to_string_lossy().to_string();
        let Ok(files) = std::fs::read_dir(&session_path) else {
            continue;
        };
        for file_entry in files.flatten() {
            let path = file_entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(delta) = serde_json::from_str::<SharpshooterDelta>(&raw)
            {
                rows.push((session_id.clone(), path, delta));
            }
        }
    }
    rows.sort_by(|a, b| a.1.cmp(&b.1));
    rows
}

struct LockGuard {
    path: PathBuf,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_file(&self.path) {
            crate::logging::debug(&format!(
                "sharpshooter::LockGuard: failed removing {}: {err}",
                self.path.display()
            ));
        }
    }
}

fn acquire_lock(bank_dir: &Path) -> Result<Option<LockGuard>> {
    std::fs::create_dir_all(bank_dir)?;
    let lock_path = bank_dir.join("consolidate.lock");
    if lock_path.exists() {
        let ts = match std::fs::read_to_string(&lock_path) {
            Ok(s) => match serde_json::from_str::<serde_json::Value>(&s) {
                Ok(v) => v.get("ts").and_then(|t| t.as_i64()),
                Err(_) => None,
            },
            Err(_) => None,
        };
        let stale = ts.is_none_or(|ts| now_unix_secs().saturating_sub(ts) > STALE_LOCK_SECS);
        if stale {
            if let Err(err) = std::fs::remove_file(&lock_path) {
                crate::logging::debug(&format!(
                    "sharpshooter::acquire_lock: failed removing stale lock {}: {err}",
                    lock_path.display()
                ));
            }
        } else {
            return Ok(None);
        }
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
    {
        Ok(mut file) => {
            use std::io::Write as _;
            let payload = json!({ "pid": std::process::id(), "ts": now_unix_secs() }).to_string();
            if let Err(err) = file.write_all(payload.as_bytes()) {
                crate::logging::debug(&format!(
                    "sharpshooter::acquire_lock: failed writing lock metadata: {err}"
                ));
            }
            Ok(Some(LockGuard { path: lock_path }))
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn read_project_docs(primary_root: &Path) -> String {
    let mut parts = Vec::new();
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let path = primary_root.join(name);
        if let Ok(content) = std::fs::read_to_string(&path)
            && !content.trim().is_empty()
        {
            parts.push(format!("### {name}\n{}", content.trim()));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        truncate_to_token_budget(&parts.join("\n\n"), PROJECT_DOCS_TOKEN_CAP)
    }
}

fn enforce_line_cap(content: &str) -> String {
    let redacted = redact_memory_secrets(content.trim());
    if redacted.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = redacted.lines().take(MAX_LINES_PER_FILE).collect();
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Run consolidation if queued deltas exist and timer/backoff permit (or `force = true`).
pub async fn run_consolidation(
    bank_dir: &Path,
    primary_root: &Path,
    config: &SharpshooterConfig,
    force: bool,
    provider_override: Option<&Arc<dyn Provider>>,
) -> Result<ConsolidationOutcome> {
    let bank_generation = super::bank_generation(bank_dir);
    let queued = list_queued_files(bank_dir);
    if queued.is_empty() {
        return Ok(ConsolidationOutcome {
            ran: false,
            skipped_reason: Some("queue is empty".to_string()),
            ..Default::default()
        });
    }

    let mut state = load_state(bank_dir);
    let now = now_unix_secs();
    if !force {
        if let Some(next_retry) = state.next_retry_unix
            && now < next_retry
        {
            return Ok(ConsolidationOutcome {
                ran: false,
                skipped_reason: Some("backoff active".to_string()),
                ..Default::default()
            });
        }
        let min_interval = (config.effective_interval_minutes() * 60) as i64;
        if let Some(last_unix) = state.last_consolidated_unix
            && now.saturating_sub(last_unix) < min_interval
        {
            return Ok(ConsolidationOutcome {
                ran: false,
                skipped_reason: Some("interval not elapsed".to_string()),
                ..Default::default()
            });
        }
    }

    let Some(_lock) = acquire_lock(bank_dir)? else {
        return Ok(ConsolidationOutcome {
            ran: false,
            skipped_reason: Some("consolidation already locked".to_string()),
            ..Default::default()
        });
    };

    let existing_arch = std::fs::read_to_string(bank_dir.join("architecture.md")).unwrap_or_else(|_| String::new());
    let existing_prod = std::fs::read_to_string(bank_dir.join("product.md")).unwrap_or_else(|_| String::new());
    let existing_style = std::fs::read_to_string(bank_dir.join("style.md")).unwrap_or_else(|_| String::new());
    let had_existing =
        !existing_arch.trim().is_empty() || !existing_prod.trim().is_empty() || !existing_style.trim().is_empty();

    let mut grouped: BTreeMap<String, Vec<&SharpshooterDelta>> = BTreeMap::new();
    for (session_id, _, delta) in &queued {
        grouped.entry(session_id.clone()).or_default().push(delta);
    }
    let project_docs = read_project_docs(primary_root);
    let mut input = String::new();
    input.push_str("## Existing Files\n\n");
    input.push_str(&format!("### architecture.md\n{}\n\n", existing_arch.trim()));
    input.push_str(&format!("### product.md\n{}\n\n", existing_prod.trim()));
    input.push_str(&format!("### style.md\n{}\n\n", existing_style.trim()));
    if !project_docs.is_empty() {
        input.push_str("## Project Documentation (do not duplicate)\n\n");
        input.push_str(&project_docs);
        input.push_str("\n\n");
    }
    input.push_str("## Queued Deltas\n\n");
    input.push_str(&serde_json::to_string_pretty(&grouped)?);

    let tool = replace_memory_files_tool_definition();
    let call_res = match provider_override {
        Some(provider) => {
            llm::complete_tool_json_with_provider(provider, CONSOLIDATE_SYSTEM_PROMPT, &input, tool).await
        }
        None => {
            llm::complete_tool_json(
                config.model.as_deref(),
                ModelRole::Aux,
                CONSOLIDATE_SYSTEM_PROMPT,
                &input,
                tool,
            )
            .await
        }
    };

    let raw = match call_res {
        Ok(val) => val,
        Err(err) => {
            record_failure(&mut state, &err.to_string());
            if let Err(save_err) = save_state(bank_dir, &state) {
                crate::logging::warn(&format!("sharpshooter::consolidate: save_state failed: {save_err}"));
            }
            return Err(err);
        }
    };

    let parsed: ReplaceMemoryFilesArgs = match serde_json::from_value(raw) {
        Ok(val) => val,
        Err(err) => {
            record_failure(&mut state, &format!("invalid replace_memory_files payload: {err}"));
            if let Err(save_err) = save_state(bank_dir, &state) {
                crate::logging::warn(&format!("sharpshooter::consolidate: save_state failed: {save_err}"));
            }
            bail!("invalid replace_memory_files payload: {err}");
        }
    };

    let arch_out = enforce_line_cap(&parsed.architecture);
    let prod_out = enforce_line_cap(&parsed.product);
    let style_out = enforce_line_cap(&parsed.style);

    if had_existing && arch_out.is_empty() && prod_out.is_empty() && style_out.is_empty() {
        let msg = "refused to overwrite non-empty sharpshooter memory files with an all-empty consolidation result";
        record_failure(&mut state, msg);
        if let Err(save_err) = save_state(bank_dir, &state) {
            crate::logging::warn(&format!("sharpshooter::consolidate: save_state failed: {save_err}"));
        }
        bail!("{msg}");
    }

    let mut written = 0usize;
    let consumed = queued.len();
    let write_lock = super::bank_write_lock(bank_dir);
    {
        let _guard = write_lock.lock().unwrap_or_else(|p| p.into_inner());
        // `/memory clear` bumps the bank generation under this same lock; a consolidation
        // that started before the clear must not write the old decisions back.
        if super::bank_generation(bank_dir) != bank_generation {
            return Ok(ConsolidationOutcome {
                ran: false,
                skipped_reason: Some("bank was cleared during consolidation".to_string()),
                ..Default::default()
            });
        }

        for (name, body) in [
            ("architecture.md", arch_out),
            ("product.md", prod_out),
            ("style.md", style_out),
        ] {
            let path = bank_dir.join(name);
            if body.is_empty() {
                if path.exists()
                    && let Err(err) = std::fs::remove_file(&path)
                {
                    crate::logging::debug(&format!(
                        "sharpshooter::consolidate: failed removing empty file {}: {err}",
                        path.display()
                    ));
                }
            } else {
                write_atomic(&path, &body)?;
                written += 1;
            }
        }

        for (_, path, _) in queued {
            if let Err(err) = std::fs::remove_file(&path) {
                crate::logging::debug(&format!(
                    "sharpshooter::consolidate: failed removing queued file {}: {err}",
                    path.display()
                ));
            }
            if let Some(parent) = path.parent()
                && std::fs::read_dir(parent).is_ok_and(|mut it| it.next().is_none())
                && let Err(err) = std::fs::remove_dir(parent)
            {
                crate::logging::debug(&format!(
                    "sharpshooter::consolidate: failed removing empty queue dir {}: {err}",
                    parent.display()
                ));
            }
        }

        state.last_consolidated_at = Some(now_rfc3339());
        state.last_consolidated_unix = Some(now_unix_secs());
        state.last_result = Some(format!("consolidated {consumed} delta(s) into {written} file(s)"));
        state.last_error = None;
        state.consecutive_failures = 0;
        state.next_retry_unix = None;
        save_state(bank_dir, &state)?;
    }

    Ok(ConsolidationOutcome {
        ran: true,
        skipped_reason: None,
        deltas_consumed: consumed,
        files_written: written,
    })
}

fn record_failure(state: &mut SharpshooterState, err: &str) {
    state.consecutive_failures = state.consecutive_failures.saturating_add(1);
    let shift = state.consecutive_failures.saturating_sub(1).min(10);
    let delay = (BACKOFF_BASE_SECS.saturating_mul(1_i64 << shift)).min(BACKOFF_MAX_SECS);
    state.last_error = Some(redact_memory_secrets(err));
    state.last_result = Some("failed".to_string());
    state.next_retry_unix = Some(now_unix_secs().saturating_add(delay));
}
