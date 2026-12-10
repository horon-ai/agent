//! Local background session-summary memory backend (`[memory] backend = "local"`).
//!
//! Produces `MEMORY.md`, `memory_summary.md`, `skills/<name>/SKILL.md`, and manual
//! `learned.md` lessons under `$HORON_HOME/memories/local/<project-bank>/`, exposed
//! via `memory://root` and `# Memory Guidance`.

pub mod pipeline;
pub mod storage;

use crate::config::LocalMemoriesConfig;
use crate::memory_backends::bank::{
    ProjectIdentity, memories_root_dir, today_ymd, truncate_to_token_budget, write_atomic,
};
use crate::memory_backends::redact::redact_memory_secrets;
use crate::memory_backends::types::MemoryCommandReply;
use anyhow::{Result, bail};
use serde_json::json;
use std::path::{Component, Path, PathBuf};

pub const LEARNED_MAX_ENTRIES: usize = 100;
pub const LEARNED_MAX_BODY_CHARS: usize = 2000;
pub const LEARNED_MAX_CONTEXT_CHARS: usize = 400;

pub fn project_dir_for(identity: &ProjectIdentity) -> Result<PathBuf> {
    Ok(memories_root_dir()?.join("local").join(&identity.bank_slug))
}

/// Start the asynchronous Phase 1 + Phase 2 background pipeline for a main session.
pub fn spawn_startup_pipeline(identity: ProjectIdentity, config: LocalMemoriesConfig, exclude_session_id: String) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        let Ok(project_dir) = project_dir_for(&identity) else {
            return;
        };
        let Ok(db_path) = storage::coordinator_db_path() else {
            return;
        };
        if let Err(err) = pipeline::run_pipeline(
            &identity,
            &project_dir,
            &db_path,
            &config,
            pipeline::PipelineRunOptions {
                exclude_session_id: Some(&exclude_session_id),
                force_phase2: false,
                ignore_idle_filter: false,
                provider_override: None,
            },
        )
        .await
        {
            crate::logging::debug(&format!("local::spawn_startup_pipeline failed: {err}"));
        }
    });
}

/// Append a durable lesson into `learned.md` (newest-first, deduplicated, capped at 100 entries).
///
/// Intentionally does not mutate the live session's cached prompt snapshot; the entry
/// becomes visible on the next session or after `/memory sync`.
pub fn record_learned_lesson(
    identity: &ProjectIdentity,
    lesson: &str,
    context: Option<&str>,
) -> Result<(PathBuf, usize)> {
    let body = redact_memory_secrets(lesson.trim());
    if body.is_empty() {
        bail!("Lesson content cannot be empty");
    }
    let body = clip_chars(&body, LEARNED_MAX_BODY_CHARS);
    let ctx = context
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| clip_chars(&redact_memory_secrets(c), LEARNED_MAX_CONTEXT_CHARS));
    let single_line_body = body.replace('\n', " ");
    let entry_line = match ctx {
        Some(ctx) => format!(
            "- [{}] {} (context: {})",
            today_ymd(),
            single_line_body,
            ctx.replace('\n', " ")
        ),
        None => format!("- [{}] {}", today_ymd(), single_line_body),
    };

    let project_dir = project_dir_for(identity)?;
    let path = project_dir.join("learned.md");
    let existing = std::fs::read_to_string(&path).unwrap_or_else(|_| String::new());
    let mut entries: Vec<String> = existing
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("- "))
        .map(ToString::to_string)
        .collect();

    let normalized_new = normalize_lesson_key(&entry_line);
    entries.retain(|existing_line| normalize_lesson_key(existing_line) != normalized_new);
    entries.insert(0, entry_line);
    entries.truncate(LEARNED_MAX_ENTRIES);

    let mut content = String::from("# Learned Lessons\n\n");
    for line in &entries {
        content.push_str(line);
        content.push('\n');
    }
    write_atomic(&path, &content)?;
    Ok((path, entries.len()))
}

fn normalize_lesson_key(line: &str) -> String {
    let trimmed = line.trim().strip_prefix("- ").unwrap_or(line.trim());
    let without_date = if trimmed.starts_with('[')
        && let Some((_, rest)) = trimmed.split_once(']')
    {
        rest.trim()
    } else {
        trimmed
    };
    without_date.to_ascii_lowercase()
}

fn clip_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((idx, _)) => text[..idx].to_string(),
        None => text.to_string(),
    }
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
