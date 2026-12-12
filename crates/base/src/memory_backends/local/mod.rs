//! Local background session-summary memory backend (`[memory] backend = "local"`).
//!
//! Produces `MEMORY.md`, `memory_summary.md`, and `skills/<name>/SKILL.md` under
//! `$HORON_HOME/memories/local/<project-bank>/`, while preserving a user-owned
//! `learned.md` beside them. Everything is exposed via `memory://root` and
//! `# Memory Guidance`.

pub mod pipeline;
mod session_source;
pub mod storage;

use crate::config::LocalMemoriesConfig;
use crate::memory_backends::bank::{
    ProjectIdentity, memories_root_dir, now_unix_secs, truncate_to_token_budget, write_atomic,
};
use crate::memory_backends::types::MemoryCommandReply;
use crate::provider::Provider;
use anyhow::{Result, bail};
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Marker written by `/memory sync`; the next session start consumes it once.
pub const SYNC_REQUEST_FILE: &str = "sync.requested";

pub fn project_dir_for(identity: &ProjectIdentity) -> Result<PathBuf> {
    Ok(memories_root_dir()?.join("local").join(&identity.bank_slug))
}

fn sync_request_path(identity: &ProjectIdentity) -> Option<PathBuf> {
    match project_dir_for(identity) {
        Ok(dir) => Some(dir.join(SYNC_REQUEST_FILE)),
        Err(err) => {
            crate::logging::debug(&format!("local::sync_request_path failed: {err}"));
            None
        }
    }
}

fn sync_requested(identity: &ProjectIdentity) -> bool {
    sync_request_path(identity).is_some_and(|path| path.is_file())
}

fn clear_sync_request(identity: &ProjectIdentity) {
    let Some(path) = sync_request_path(identity) else {
        return;
    };
    if let Err(err) = std::fs::remove_file(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        crate::logging::warn(&format!(
            "local::clear_sync_request: failed removing {}: {err}",
            path.display()
        ));
    }
}

/// Run the Phase 1 + Phase 2 pipeline for a main session.
///
/// A pending `/memory sync` marker makes this run the full consolidation now,
/// including sessions inside the idle window, and is consumed only after the
/// run succeeds.
pub async fn run_startup_pipeline(
    identity: &ProjectIdentity,
    config: &LocalMemoriesConfig,
    exclude_session_id: &str,
    provider_override: Option<&Arc<dyn Provider>>,
) -> Result<pipeline::LocalPipelineOutcome> {
    let project_dir = project_dir_for(identity)?;
    let db_path = storage::coordinator_db_path()?;
    let scheduled = sync_requested(identity);
    let outcome = pipeline::run_pipeline(
        identity,
        &project_dir,
        &db_path,
        config,
        pipeline::PipelineRunOptions {
            exclude_session_id: Some(exclude_session_id),
            force_phase2: scheduled,
            ignore_idle_filter: scheduled,
            provider_override,
        },
    )
    .await?;
    if scheduled {
        clear_sync_request(identity);
    }
    Ok(outcome)
}

/// Start the asynchronous Phase 1 + Phase 2 background pipeline for a main session.
pub fn spawn_startup_pipeline(identity: ProjectIdentity, config: LocalMemoriesConfig, exclude_session_id: String) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        if let Err(err) = run_startup_pipeline(&identity, &config, &exclude_session_id, None).await {
            crate::logging::debug(&format!("local::spawn_startup_pipeline failed: {err}"));
        }
    });
}

/// Build the `# Memory Guidance` developer prompt block for `local` sessions.
pub fn build_developer_instructions(identity: &ProjectIdentity, config: &LocalMemoriesConfig) -> Option<String> {
    let Ok(project_dir) = project_dir_for(identity) else {
        return None;
    };
    let summary = std::fs::read_to_string(project_dir.join("memory_summary.md")).unwrap_or_else(|_| String::new());
    let learned = std::fs::read_to_string(project_dir.join("learned.md")).unwrap_or_else(|_| String::new());
    if summary.trim().is_empty() && learned.trim().is_empty() {
        return None;
    }
    let mut sections = vec![
        "# Memory Guidance".to_string(),
        "Root: memory://root (read `memory://root`, `memory://root/MEMORY.md`, `memory://root/learned.md`, or `memory://root/skills/<name>/SKILL.md`).".to_string(),
        "Memory is background context. The current user instruction and the code in this repository take precedence over anything here when they conflict.".to_string(),
    ];
    if !summary.trim().is_empty() {
        sections.push(summary.trim().to_string());
    }
    if !learned.trim().is_empty() {
        sections.push(learned.trim().to_string());
    }
    Some(truncate_to_token_budget(
        &sections.join("\n\n"),
        config.summary_injection_token_limit.max(256),
    ))
}

/// Resolve `memory://root` and `memory://root/<relpath>` strictly within the project's local memory root.
pub fn read_memory_url(identity: &ProjectIdentity, target: &str) -> Result<String> {
    let project_dir = project_dir_for(identity)?;
    let trimmed = target.trim().trim_matches('/');
    let rel = if trimmed.is_empty() || trimmed == "root" {
        ""
    } else if let Some(rest) = trimmed.strip_prefix("root/") {
        rest
    } else {
        bail!("Local memory URLs must start with `memory://root` (got `memory://{trimmed}`)");
    };

    if rel.is_empty() {
        let mut listing = vec![format!(
            "Local memory root (`memory://root`, project `{}`):",
            identity.bank_slug
        )];
        for name in ["MEMORY.md", "memory_summary.md", "learned.md"] {
            let path = project_dir.join(name);
            if path.is_file() {
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                listing.push(format!("- memory://root/{name} ({bytes} bytes)"));
            }
        }
        let skills_dir = project_dir.join("skills");
        if skills_dir.is_dir()
            && let Ok(entries) = std::fs::read_dir(&skills_dir)
        {
            let mut skills: Vec<String> = entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    e.path().join("SKILL.md").is_file().then_some(name)
                })
                .collect();
            skills.sort();
            for skill in skills {
                listing.push(format!("- memory://root/skills/{skill}/SKILL.md"));
            }
        }
        if listing.len() == 1 {
            listing.push("- (empty — no consolidated memory files yet)".to_string());
        }
        return Ok(listing.join("\n"));
    }

    // Strict traversal rejection before touching the filesystem.
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        bail!("Refused path traversal in memory URL `memory://root/{rel}`");
    }

    let candidate = project_dir.join(rel_path);
    if !candidate.exists() {
        bail!("Local memory file not found: `memory://root/{rel}`");
    }
    let canonical_root = std::fs::canonicalize(&project_dir)?;
    let canonical_target = std::fs::canonicalize(&candidate)?;
    if !canonical_target.starts_with(&canonical_root) {
        bail!("Refused symlink escape outside memory://root for `{rel}`");
    }
    if canonical_target.is_dir() {
        let mut items = Vec::new();
        for entry in std::fs::read_dir(&canonical_target)?.flatten() {
            items.push(entry.file_name().to_string_lossy().to_string());
        }
        items.sort();
        return Ok(items.join("\n"));
    }
    Ok(std::fs::read_to_string(canonical_target)?)
}

pub fn stats(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let project_dir = project_dir_for(identity)?;
    let db_path = storage::coordinator_db_path()?;
    let conn = storage::open_coordinator_db(&db_path)?;
    let outputs = storage::list_stage1_outputs(&conn, &identity.bank_slug, 500)?;
    let job = storage::get_job_state(&conn, &identity.bank_slug)?;
    let memory_bytes = std::fs::metadata(project_dir.join("MEMORY.md"))
        .map(|m| m.len())
        .unwrap_or(0);
    let summary_bytes = std::fs::metadata(project_dir.join("memory_summary.md"))
        .map(|m| m.len())
        .unwrap_or(0);
    let learned_count = std::fs::read_to_string(project_dir.join("learned.md"))
        .map(|s| s.lines().filter(|l| l.trim_start().starts_with("- ")).count())
        .unwrap_or(0);
    let msg = format!(
        "Local memory stats (project: {}):\n- stage1 outputs: {}\n- MEMORY.md: {} bytes\n- memory_summary.md: {} bytes\n- learned.md: {} lesson(s)\n- watermarks: input={}, done={}",
        identity.bank_slug,
        outputs.len(),
        memory_bytes,
        summary_bytes,
        learned_count,
        job.as_ref().map(|j| j.input_watermark).unwrap_or(0),
        job.as_ref().map(|j| j.done_watermark).unwrap_or(0),
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "local",
            "project": identity.bank_slug,
            "dir": project_dir,
            "stage1_outputs": outputs.len(),
            "memory_md_bytes": memory_bytes,
            "memory_summary_bytes": summary_bytes,
            "learned_count": learned_count,
            "job": job,
        }),
        msg,
    ))
}

pub fn diagnose(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let project_dir = project_dir_for(identity)?;
    let db_path = storage::coordinator_db_path()?;
    let conn = storage::open_coordinator_db(&db_path)?;
    let job = storage::get_job_state(&conn, &identity.bank_slug)?;
    let provider_ready = crate::provider::active_provider_fork().is_some();
    let msg = format!(
        "Local memory diagnose (project: {}):\n- dir: {}\n- coordinator db: {}\n- provider available: {}\n- last error: {}",
        identity.bank_slug,
        project_dir.display(),
        db_path.display(),
        provider_ready,
        job.as_ref().and_then(|j| j.last_error.as_deref()).unwrap_or("none"),
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "local",
            "project": identity.bank_slug,
            "dir": project_dir,
            "coordinator_db": db_path,
            "provider_available": provider_ready,
            "job": job,
        }),
        msg,
    ))
}

pub async fn sync_now(
    identity: &ProjectIdentity,
    config: &LocalMemoriesConfig,
    exclude_session_id: Option<&str>,
    rebuild: bool,
) -> Result<MemoryCommandReply> {
    if !rebuild {
        let project_dir = project_dir_for(identity)?;
        write_atomic(&project_dir.join(SYNC_REQUEST_FILE), &format!("{}\n", now_unix_secs()))?;
        return Ok(MemoryCommandReply::ok(
            json!({ "backend": "local", "scheduled": true, "runs_at": "next_session_start" }),
            "Local memory sync scheduled; it runs at the next session start.",
        ));
    }
    let project_dir = project_dir_for(identity)?;
    let db_path = storage::coordinator_db_path()?;
    let outcome = pipeline::run_pipeline(
        identity,
        &project_dir,
        &db_path,
        config,
        pipeline::PipelineRunOptions {
            exclude_session_id,
            force_phase2: true,
            ignore_idle_filter: rebuild,
            provider_override: None,
        },
    )
    .await?;
    let msg = format!(
        "Local memory {} complete: stage1_processed={}, stage1_failed={}, phase2_ran={}, skills_written={}.",
        if rebuild { "rebuild" } else { "sync" },
        outcome.stage1_processed,
        outcome.stage1_failed,
        outcome.phase2_ran,
        outcome.skills_written
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "local",
            "stage1_processed": outcome.stage1_processed,
            "stage1_failed": outcome.stage1_failed,
            "phase2_ran": outcome.phase2_ran,
            "skills_written": outcome.skills_written,
        }),
        msg,
    )
    .with_refresh())
}

pub fn clear(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let project_dir = project_dir_for(identity)?;
    if project_dir.exists() {
        std::fs::remove_dir_all(&project_dir)?;
    }
    let db_path = storage::coordinator_db_path()?;
    if db_path.exists()
        && let Ok(conn) = storage::open_coordinator_db(&db_path)
        && let Err(err) = storage::clear_project_state(&conn, &identity.bank_slug)
    {
        crate::logging::warn(&format!("local::clear: failed clearing coordinator rows: {err}"));
    }
    Ok(MemoryCommandReply::ok(
        json!({ "backend": "local", "project": identity.bank_slug, "cleared": true }),
        format!("Cleared local memory for project '{}'.", identity.bank_slug),
    )
    .with_refresh())
}
