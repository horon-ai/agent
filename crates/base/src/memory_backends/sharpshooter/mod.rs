//! Sharpshooter memory backend (`[memory] backend = "sharpshooter"`).
//!
//! Stores project decisions across three capped Markdown files (`architecture.md`,
//! `product.md`, `style.md`), queues friction-verified deltas per user prompt,
//! and consolidates them on a background cadence or via `/memory sync`.

pub mod consolidate;
pub mod extract;

use crate::config::SharpshooterConfig;
use crate::memory_backends::bank::{
    ProjectIdentity, memories_root_dir, now_unix_secs, truncate_to_token_budget, write_atomic,
};
use crate::memory_backends::types::MemoryCommandReply;
use anyhow::{Result, bail};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

pub const SHARPSHOOTER_FILES: [&str; 3] = ["architecture.md", "product.md", "style.md"];

static IN_FLIGHT_EXTRACTORS: LazyLock<Mutex<HashMap<String, Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SCHEDULER_TARGETS: LazyLock<Mutex<BTreeMap<PathBuf, (PathBuf, SharpshooterConfig)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static SCHEDULER_STARTED: AtomicBool = AtomicBool::new(false);

pub fn bank_dir_for(identity: &ProjectIdentity) -> Result<PathBuf> {
    Ok(memories_root_dir()?.join("sharpshooter").join(&identity.bank_slug))
}

/// Register this project's sharpshooter bank with the 1-minute background consolidation tick.
pub fn ensure_scheduler_started(identity: &ProjectIdentity, config: &SharpshooterConfig) {
    let Ok(bank_dir) = bank_dir_for(identity) else {
        return;
    };
    if let Ok(mut map) = SCHEDULER_TARGETS.lock() {
        map.insert(bank_dir, (identity.primary_root.clone(), config.clone()));
    }
    if SCHEDULER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let snapshot: Vec<(PathBuf, PathBuf, SharpshooterConfig)> = match SCHEDULER_TARGETS.lock() {
                    Ok(map) => map
                        .iter()
                        .map(|(bank, (root, cfg))| (bank.clone(), root.clone(), cfg.clone()))
                        .collect(),
                    Err(_) => Vec::new(),
                };
                for (bank_dir, primary_root, cfg) in snapshot {
                    if let Err(err) = consolidate::run_consolidation(&bank_dir, &primary_root, &cfg, false, None).await
                    {
                        crate::logging::debug(&format!("sharpshooter::scheduler consolidation failed: {err}"));
                    }
                }
            }
        });
    } else {
        SCHEDULER_STARTED.store(false, Ordering::SeqCst);
    }
}

/// Queue verified deltas as individual lock-free JSON files under `queue/<session_id>/`.
pub fn enqueue_deltas(bank_dir: &Path, session_id: &str, deltas: &[extract::SharpshooterDelta]) -> Result<usize> {
    if deltas.is_empty() {
        return Ok(0);
    }
    let session_safe = crate::memory_backends::bank::sanitize_label(session_id);
    let session_dir = bank_dir.join("queue").join(session_safe);
    std::fs::create_dir_all(&session_dir)?;
    let ts36 = base36_u64(now_unix_secs().max(0) as u64);
    for delta in deltas {
        let nonce = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let file = session_dir.join(format!("{ts36}-{nonce}.json"));
        write_atomic(&file, &serde_json::to_string_pretty(delta)?)?;
    }
    Ok(deltas.len())
}

/// Trigger non-blocking delta extraction for a main-session user prompt (max 1 in-flight per session).
pub fn spawn_prompt_extraction(
    identity: ProjectIdentity,
    session_id: String,
    config: SharpshooterConfig,
    current_prompt: String,
    previous_user: Option<String>,
    previous_assistant: Option<String>,
) {
    if !extract::prompt_qualifies(&current_prompt, &config) {
        return;
    }
    let flag = {
        let mut map = IN_FLIGHT_EXTRACTORS.lock().unwrap_or_else(|p| p.into_inner());
        map.entry(session_id.clone())
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone()
    };
    if flag
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        flag.store(false, Ordering::SeqCst);
        return;
    };
    handle.spawn(async move {
        struct Reset(Arc<AtomicBool>);
        impl Drop for Reset {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _reset = Reset(flag);
        if let Ok(bank_dir) = bank_dir_for(&identity)
            && let Ok(deltas) = extract::extract_deltas(
                &config,
                &current_prompt,
                previous_user.as_deref(),
                previous_assistant.as_deref(),
            )
            .await
            && !deltas.is_empty()
            && let Err(err) = enqueue_deltas(&bank_dir, &session_id, &deltas)
        {
            crate::logging::warn(&format!("sharpshooter::spawn_prompt_extraction enqueue failed: {err}"));
        }
    });
}

/// Build the developer instructions payload injected for Sharpshooter sessions.
pub fn build_developer_instructions(identity: &ProjectIdentity, config: &SharpshooterConfig) -> Option<String> {
    let Ok(bank_dir) = bank_dir_for(identity) else {
        return None;
    };
    let mut sections = Vec::new();
    for (file, heading) in [
        ("architecture.md", "architecture"),
        ("product.md", "product"),
        ("style.md", "style"),
    ] {
        let path = bank_dir.join(file);
        if let Ok(body) = std::fs::read_to_string(&path)
            && !body.trim().is_empty()
        {
            sections.push(format!("## {heading}\n{}", body.trim()));
        }
    }
    if sections.is_empty() {
        return None;
    }
    let raw = format!(
        "Project decision memory (sharpshooter). Treat these decisions as authoritative unless the user explicitly overrides them:\n\n{}",
        sections.join("\n\n")
    );
    Some(truncate_to_token_budget(&raw, config.injection_token_limit))
}

/// Read a Sharpshooter file for `read memory://...`.
pub fn read_memory_url(identity: &ProjectIdentity, target: &str) -> Result<String> {
    let bank_dir = bank_dir_for(identity)?;
    let trimmed = target.trim().trim_matches('/');
    if trimmed.is_empty() {
        let mut lines = vec![format!("Sharpshooter memory bank ({}):", identity.bank_slug)];
        for file in SHARPSHOOTER_FILES {
            let path = bank_dir.join(file);
            let line_count = std::fs::read_to_string(&path).map(|s| s.lines().count()).unwrap_or(0);
            lines.push(format!("- memory://{file} ({line_count} lines)"));
        }
        return Ok(lines.join("\n"));
    }
    if !SHARPSHOOTER_FILES.contains(&trimmed) {
        bail!("Unknown sharpshooter file 'memory://{trimmed}'. Available: architecture.md, product.md, style.md");
    }
    let path = bank_dir.join(trimmed);
    if !path.exists() {
        bail!("Sharpshooter file 'memory://{trimmed}' is empty (not written yet).");
    }
    Ok(std::fs::read_to_string(path)?)
}

pub fn stats(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let state = consolidate::load_state(&bank_dir);
    let queued = consolidate::list_queued_files(&bank_dir);
    let mut file_stats = serde_json::Map::new();
    let mut lines = vec![format!("Sharpshooter stats (bank: {}):", identity.bank_slug)];
    for file in SHARPSHOOTER_FILES {
        let content = std::fs::read_to_string(bank_dir.join(file)).unwrap_or_else(|_| String::new());
        let line_count = content.lines().count();
        let bytes = content.len();
        file_stats.insert(file.to_string(), json!({ "lines": line_count, "bytes": bytes }));
        lines.push(format!(
            "- {file}: {line_count}/{} lines ({bytes} bytes)",
            consolidate::MAX_LINES_PER_FILE
        ));
    }
    lines.push(format!("- queued deltas: {}", queued.len()));
    if let Some(last) = state.last_consolidated_at.as_deref() {
        lines.push(format!("- last consolidated: {last}"));
    }
    if let Some(result) = state.last_result.as_deref() {
        lines.push(format!("- last result: {result}"));
    }
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "sharpshooter",
            "bank": identity.bank_slug,
            "path": bank_dir,
            "files": file_stats,
            "queued_deltas": queued.len(),
            "state": state,
        }),
        lines.join("\n"),
    ))
}

pub fn diagnose(identity: &ProjectIdentity, config: &SharpshooterConfig) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let state = consolidate::load_state(&bank_dir);
    let queued = consolidate::list_queued_files(&bank_dir);
    let lock_present = bank_dir.join("consolidate.lock").exists();
    let provider_ready = crate::provider::active_provider_fork().is_some();
    let lines = vec![
        format!("Sharpshooter diagnose (bank: {}):", identity.bank_slug),
        format!("- dir: {}", bank_dir.display()),
        format!("- model: {}", config.model.as_deref().unwrap_or("aux (default)")),
        format!("- provider available: {provider_ready}"),
        format!("- min_prompt_length: {}", config.effective_min_prompt_length()),
        format!("- interval_minutes: {}", config.effective_interval_minutes()),
        format!("- queued deltas: {}", queued.len()),
        format!("- lock present: {lock_present}"),
        format!("- consecutive failures: {}", state.consecutive_failures),
        format!("- last error: {}", state.last_error.as_deref().unwrap_or("none")),
    ];
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "sharpshooter",
            "bank": identity.bank_slug,
            "dir": bank_dir,
            "provider_available": provider_ready,
            "queued_deltas": queued.len(),
            "lock_present": lock_present,
            "state": state,
        }),
        lines.join("\n"),
    ))
}

pub fn queue_preview(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let queued = consolidate::list_queued_files(&bank_dir);
    if queued.is_empty() {
        return Ok(MemoryCommandReply::ok(
            json!({ "backend": "sharpshooter", "queued": 0, "sessions": {} }),
            "Sharpshooter queue is empty.",
        ));
    }
    let mut by_session: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
    let mut lines = vec![format!("Sharpshooter queue ({} pending delta(s)):", queued.len())];
    for (session_id, _, delta) in &queued {
        by_session
            .entry(session_id.clone())
            .or_default()
            .push(serde_json::to_value(delta)?);
    }
    for (session_id, items) in &by_session {
        lines.push(format!("\nSession {session_id} ({}):", items.len()));
        for item in items {
            let kind = item["kind"].as_str().unwrap_or("unknown");
            let stmt = item["statement"].as_str().unwrap_or("");
            lines.push(format!("  - [{kind}] {stmt}"));
        }
    }
    Ok(MemoryCommandReply::ok(
        json!({ "backend": "sharpshooter", "queued": queued.len(), "sessions": by_session }),
        lines.join("\n"),
    ))
}

pub async fn sync_now(identity: &ProjectIdentity, config: &SharpshooterConfig) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let outcome = consolidate::run_consolidation(&bank_dir, &identity.primary_root, config, true, None).await?;
    let msg = if outcome.ran {
        format!(
            "Sharpshooter consolidated {} queued delta(s) into {} file(s).",
            outcome.deltas_consumed, outcome.files_written
        )
    } else {
        format!(
            "Sharpshooter sync skipped: {}.",
            outcome.skipped_reason.as_deref().unwrap_or("nothing to consolidate")
        )
    };
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "sharpshooter",
            "ran": outcome.ran,
            "deltas_consumed": outcome.deltas_consumed,
            "files_written": outcome.files_written,
            "skipped_reason": outcome.skipped_reason,
        }),
        msg,
    )
    .with_refresh())
}

pub fn clear(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    if bank_dir.exists() {
        std::fs::remove_dir_all(&bank_dir)?;
    }
    Ok(MemoryCommandReply::ok(
        json!({ "backend": "sharpshooter", "bank": identity.bank_slug, "cleared": true }),
        format!("Cleared sharpshooter memory bank '{}'.", identity.bank_slug),
    )
    .with_refresh())
}

fn base36_u64(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_string();
    }
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    buf.into_iter().rev().collect()
}
