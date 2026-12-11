//! Phase 1 (per-session rollout extraction) and Phase 2 (project consolidation)
//! pipeline for the `local` memory backend.

use super::session_source::load_session_source;
use super::storage::{self, Stage1Output};
use crate::config::{LocalMemoriesConfig, ModelRole};
use crate::memory_backends::bank::{
    ProjectIdentity, now_unix_secs, sanitize_label, truncate_to_token_budget, write_atomic,
};
use crate::memory_backends::llm;
use crate::memory_backends::redact::{redact_memory_secrets, strip_memory_protocol_tags};
use crate::message::{ContentBlock, Role};
use crate::provider::Provider;
use crate::session::StoredMessage;
use anyhow::{Result, bail};
use horon_agent_session_store::{SessionPaths, reader};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

#[derive(Debug, Clone, Default)]
pub struct LocalPipelineOutcome {
    pub stage1_processed: usize,
    pub stage1_failed: usize,
    pub phase2_ran: bool,
    pub skills_written: usize,
}

#[derive(Debug, Deserialize)]
struct Stage1Json {
    #[serde(default)]
    rollout_summary: String,
    #[serde(default)]
    rollout_slug: String,
    #[serde(default)]
    raw_memory: String,
}

#[derive(Debug, Deserialize)]
struct Phase2SkillJson {
    name: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct Phase2Json {
    #[serde(default)]
    memory_md: String,
    #[serde(default)]
    memory_summary: String,
    #[serde(default)]
    skills: Vec<Phase2SkillJson>,
}

const PHASE1_SYSTEM: &str = r#"You summarize one completed coding agent session into durable project knowledge.
Respond with ONLY a valid JSON object matching:
{
  "rollout_slug": "short-kebab-topic",
  "rollout_summary": "2-4 sentence factual summary of what was accomplished and decided",
  "raw_memory": "Bulleted list of durable facts, gotchas, conventions, commands, and decisions useful in future sessions. Omit secrets and transient debug output."
}"#;

const PHASE2_SYSTEM: &str = r#"You consolidate per-session memories into a project's durable local memory directory.
Respond with ONLY a valid JSON object matching:
{
  "memory_md": "Full structured Markdown for MEMORY.md",
  "memory_summary": "Compact high-signal Markdown digest for memory_summary.md injected at session start",
  "skills": [
    { "name": "kebab-case-skill-name", "content": "Full SKILL.md markdown with YAML frontmatter" }
  ]
}
Never include credentials or tokens."#;

#[derive(Clone, Copy, Default)]
pub struct PipelineRunOptions<'a> {
    pub exclude_session_id: Option<&'a str>,
    pub force_phase2: bool,
    pub ignore_idle_filter: bool,
    pub provider_override: Option<&'a Arc<dyn Provider>>,
}

/// Scan persisted Horon sessions matching `identity` and run Phase 1 + Phase 2.
pub async fn run_pipeline(
    identity: &ProjectIdentity,
    project_dir: &Path,
    db_path: &Path,
    config: &LocalMemoriesConfig,
    opts: PipelineRunOptions<'_>,
) -> Result<LocalPipelineOutcome> {
    let PipelineRunOptions {
        exclude_session_id,
        force_phase2,
        ignore_idle_filter,
        provider_override,
    } = opts;
    let mut outcome = LocalPipelineOutcome::default();
    let now = now_unix_secs();
    let max_age_secs = (config.max_rollout_age_days.saturating_mul(86_400)) as i64;
    let min_idle_secs = (config.min_rollout_idle_hours.saturating_mul(3_600)) as i64;

    let candidates = collect_candidate_sessions(
        identity,
        config,
        exclude_session_id,
        now,
        max_age_secs,
        if ignore_idle_filter { 0 } else { min_idle_secs },
    );

    let concurrency = config.stage1_concurrency.max(1);
    let sem = Arc::new(Semaphore::new(concurrency));
    let mut handles = Vec::new();

    for cand in candidates.into_iter().take(config.max_rollouts_per_startup.max(1)) {
        let permit = sem.clone().acquire_owned().await?;
        let db_path = db_path.to_path_buf();
        let slug = identity.bank_slug.clone();
        let cfg = config.clone();
        let prov = provider_override.cloned();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            run_stage1_one(&db_path, &slug, cand, &cfg, prov.as_ref()).await
        }));
    }

    for handle in handles {
        if let Ok(res) = handle.await {
            match res {
                Ok(true) => outcome.stage1_processed += 1,
                Ok(false) => {}
                Err(_) => outcome.stage1_failed += 1,
            }
        }
    }

    let (phase2_ran, skills_written) =
        run_phase2(identity, project_dir, db_path, config, force_phase2, provider_override).await?;
    outcome.phase2_ran = phase2_ran;
    outcome.skills_written = skills_written;
    Ok(outcome)
}

#[derive(Debug, Clone)]
struct SessionCandidate {
    session_id: String,
    updated_unix: i64,
    transcript: String,
}

fn modified_unix_secs(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn collect_candidate_sessions(
    identity: &ProjectIdentity,
    config: &LocalMemoriesConfig,
    exclude_session_id: Option<&str>,
    now: i64,
    max_age_secs: i64,
    min_idle_secs: i64,
) -> Vec<SessionCandidate> {
    let Ok(home) = crate::storage::horon_agent_dir() else {
        return Vec::new();
    };
    // The session-source reader refuses a symlinked home (macOS `/tmp` and `/var`
    // are links); the session store already resolves it, so discovery uses the
    // same root.
    let home = home.canonicalize().unwrap_or(home);
    let paths = SessionPaths::new(home.join("sessions"));
    let Ok(mut sources) = reader::sources(&paths) else {
        return Vec::new();
    };
    sources.sort_by(|a, b| b.modified.cmp(&a.modified));

    let scan_limit = config.thread_scan_limit.max(1);
    let mut out = Vec::new();
    let mut loaded = 0usize;
    for source in sources {
        let updated_unix = modified_unix_secs(source.modified);
        if max_age_secs > 0 && now.saturating_sub(updated_unix) > max_age_secs {
            continue;
        }
        if min_idle_secs > 0 && now.saturating_sub(updated_unix) < min_idle_secs {
            continue;
        }
        let session_id = source.session_id.as_str();
        if exclude_session_id.is_some_and(|ex| ex == session_id) {
            continue;
        }
        if loaded >= scan_limit {
            break;
        }
        loaded += 1;
        let Some((parent_id, working_dir, messages)) = load_session_source(&home, &source) else {
            continue;
        };
        if parent_id.is_some() {
            continue;
        }
        let sess_identity = ProjectIdentity::from_working_dir(working_dir.as_deref());
        if sess_identity.bank_slug != identity.bank_slug {
            continue;
        }
        let transcript = extract_session_transcript(&messages, stage1_token_budget(config));
        if transcript.len() < 40 {
            continue;
        }
        out.push(SessionCandidate {
            session_id: session_id.to_string(),
            updated_unix,
            transcript,
        });
    }
    out
}

/// Token budget sent to Phase 1: the configured slice of the rollout payload.
fn stage1_token_budget(config: &LocalMemoriesConfig) -> usize {
    let percent = if config.rollout_payload_percent.is_finite() {
        config.rollout_payload_percent.clamp(0.05, 1.0)
    } else {
        1.0
    };
    ((config.phase1_input_token_limit as f64 * percent).round() as usize).max(512)
}

fn extract_session_transcript(messages: &[StoredMessage], token_limit: usize) -> String {
    let mut buf = String::new();
    for msg in messages {
        let role = match &msg.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let mut text = String::new();
        for block in &msg.content {
            if let ContentBlock::Text { text: block_text, .. } = block {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(block_text);
            }
        }
        let clean = strip_memory_protocol_tags(&text);
        if clean.is_empty() {
            continue;
        }
        buf.push_str(&format!("{role}: {clean}\n\n"));
    }
    truncate_to_token_budget(&redact_memory_secrets(&buf), token_limit.max(512))
}

async fn run_stage1_one(
    db_path: &Path,
    project_slug: &str,
    cand: SessionCandidate,
    config: &LocalMemoriesConfig,
    provider_override: Option<&Arc<dyn Provider>>,
) -> Result<bool> {
    let lease_owner = format!("s1-{}", uuid::Uuid::new_v4().simple());
    let claimed = {
        let conn = storage::open_coordinator_db(db_path)?;
        storage::try_claim_stage1_lease(
            &conn,
            &cand.session_id,
            project_slug,
            cand.updated_unix,
            &lease_owner,
            config.stage1_lease_seconds.max(15),
        )?
    };
    if !claimed {
        return Ok(false);
    }

    // Keep the claim alive while the model runs so a slow completion cannot expire
    // the lease and let a second worker summarize the same session.
    let hb_db = db_path.to_path_buf();
    let hb_id = cand.session_id.clone();
    let hb_owner = lease_owner.clone();
    let hb_lease_secs = config.stage1_lease_seconds.max(15);
    let hb_interval = (hb_lease_secs / 3).clamp(5, 60);
    let hb_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(hb_interval));
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Ok(conn) = storage::open_coordinator_db(&hb_db)
                && let Err(err) = storage::heartbeat_stage1_lease(&conn, &hb_id, &hb_owner, hb_lease_secs)
            {
                crate::logging::debug(&format!("local::stage1 heartbeat failed: {err}"));
            }
        }
    });

    let prompt = format!("Session ID: {}\n\nTranscript:\n{}", cand.session_id, cand.transcript);
    let completion = match provider_override {
        Some(provider) => llm::complete_text_with_provider(provider, PHASE1_SYSTEM, &prompt).await,
        None => llm::complete_text(config.model.as_deref(), ModelRole::Default, PHASE1_SYSTEM, &prompt).await,
    };
    hb_task.abort();

    let raw_text = match completion {
        Ok(text) => text,
        Err(err) => {
            if let Ok(conn) = storage::open_coordinator_db(db_path)
                && let Err(fail_err) = storage::fail_stage1_lease(
                    &conn,
                    &cand.session_id,
                    &lease_owner,
                    config.stage1_retry_delay_seconds,
                    &err.to_string(),
                )
            {
                crate::logging::warn(&format!("local::stage1: fail_stage1_lease error: {fail_err}"));
            }
            return Err(err);
        }
    };

    let parsed: Stage1Json =
        match llm::extract_json_value(&raw_text).and_then(|val| serde_json::from_value(val).map_err(Into::into)) {
            Ok(parsed) => parsed,
            Err(err) => {
                if let Ok(conn) = storage::open_coordinator_db(db_path)
                    && let Err(fail_err) = storage::fail_stage1_lease(
                        &conn,
                        &cand.session_id,
                        &lease_owner,
                        config.stage1_retry_delay_seconds,
                        &err.to_string(),
                    )
                {
                    crate::logging::warn(&format!("local::stage1: fail_stage1_lease error: {fail_err}"));
                }
                return Err(err);
            }
        };

    let output = Stage1Output {
        thread_id: cand.session_id,
        project_slug: project_slug.to_string(),
        rollout_slug: sanitize_label(&parsed.rollout_slug),
        rollout_summary: redact_memory_secrets(parsed.rollout_summary.trim()),
        raw_memory: redact_memory_secrets(parsed.raw_memory.trim()),
        source_updated_at: cand.updated_unix,
        generated_at: now_unix_secs(),
    };
    let conn = storage::open_coordinator_db(db_path)?;
    storage::complete_stage1_output(&conn, &output, &lease_owner)?;
    Ok(true)
}

async fn run_phase2(
    identity: &ProjectIdentity,
    project_dir: &Path,
    db_path: &Path,
    config: &LocalMemoriesConfig,
    force: bool,
    provider_override: Option<&Arc<dyn Provider>>,
) -> Result<(bool, usize)> {
    let lease_owner = format!("p2-{}", uuid::Uuid::new_v4().simple());
    let (watermark, outputs) = {
        let conn = storage::open_coordinator_db(db_path)?;
        let Some(wm) = storage::try_claim_phase2_lease(
            &conn,
            &identity.bank_slug,
            &lease_owner,
            config.phase2_lease_seconds.max(30),
            force,
        )?
        else {
            return Ok((false, 0));
        };
        let outputs =
            storage::list_stage1_outputs(&conn, &identity.bank_slug, config.max_raw_memories_for_global.max(1))?;
        (wm, outputs)
    };

    if outputs.is_empty() {
        let conn = storage::open_coordinator_db(db_path)?;
        storage::complete_phase2_lease(&conn, &identity.bank_slug, &lease_owner, watermark)?;
        return Ok((false, 0));
    }

    // Spawn lease heartbeat while Phase 2 model runs.
    let hb_db = db_path.to_path_buf();
    let hb_slug = identity.bank_slug.clone();
    let hb_owner = lease_owner.clone();
    let hb_lease_secs = config.phase2_lease_seconds.max(30);
    let hb_interval = config.phase2_heartbeat_seconds.max(5);
    let hb_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(hb_interval));
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Ok(conn) = storage::open_coordinator_db(&hb_db)
                && let Err(err) = storage::heartbeat_phase2_lease(&conn, &hb_slug, &hb_owner, hb_lease_secs)
            {
                crate::logging::debug(&format!("local::phase2 heartbeat failed: {err}"));
            }
        }
    });

    let existing_memory = std::fs::read_to_string(project_dir.join("MEMORY.md")).unwrap_or_else(|_| String::new());
    let mut prompt = String::new();
    if !existing_memory.trim().is_empty() {
        prompt.push_str("## Existing MEMORY.md\n\n");
        prompt.push_str(existing_memory.trim());
        prompt.push_str("\n\n");
    }
    prompt.push_str("## Stage 1 Session Memories\n\n");
    for item in &outputs {
        prompt.push_str(&format!(
            "### {} ({})\nSummary: {}\n{}\n\n",
            item.rollout_slug, item.thread_id, item.rollout_summary, item.raw_memory
        ));
    }
    let prompt = truncate_to_token_budget(&prompt, config.fallback_token_limit.max(2048));

    let completion = match provider_override {
        Some(provider) => llm::complete_text_with_provider(provider, PHASE2_SYSTEM, &prompt).await,
        None => llm::complete_text(config.model.as_deref(), ModelRole::Aux, PHASE2_SYSTEM, &prompt).await,
    };
    hb_task.abort();

    let raw_text = match completion {
        Ok(text) => text,
        Err(err) => {
            if let Ok(conn) = storage::open_coordinator_db(db_path)
                && let Err(fail_err) = storage::fail_phase2_lease(
                    &conn,
                    &identity.bank_slug,
                    &lease_owner,
                    config.phase2_retry_delay_seconds,
                    &err.to_string(),
                )
            {
                crate::logging::warn(&format!("local::phase2: fail_phase2_lease error: {fail_err}"));
            }
            return Err(err);
        }
    };

    let parsed: Phase2Json =
        match llm::extract_json_value(&raw_text).and_then(|val| serde_json::from_value(val).map_err(Into::into)) {
            Ok(val) => val,
            Err(err) => {
                if let Ok(conn) = storage::open_coordinator_db(db_path)
                    && let Err(fail_err) = storage::fail_phase2_lease(
                        &conn,
                        &identity.bank_slug,
                        &lease_owner,
                        config.phase2_retry_delay_seconds,
                        &err.to_string(),
                    )
                {
                    crate::logging::warn(&format!("local::phase2: fail_phase2_lease error: {fail_err}"));
                }
                return Err(err);
            }
        };

    let memory_md = redact_memory_secrets(parsed.memory_md.trim());
    let summary_md = redact_memory_secrets(parsed.memory_summary.trim());
    let mut generated_skills: Vec<(String, String)> = Vec::new();
    for skill in &parsed.skills {
        let name = sanitize_label(&skill.name);
        let body = redact_memory_secrets(skill.content.trim());
        if !name.is_empty() && !body.is_empty() {
            generated_skills.push((name, body));
        }
    }

    // A model response with no durable content would otherwise overwrite consolidated
    // memory with nothing. Preserve the previous knowledge and surface the failure.
    if memory_md.is_empty() && summary_md.is_empty() && generated_skills.is_empty() {
        let reason = "local::phase2: refusing to overwrite local memory with an empty regeneration";
        if let Ok(conn) = storage::open_coordinator_db(db_path)
            && let Err(fail_err) = storage::fail_phase2_lease(
                &conn,
                &identity.bank_slug,
                &lease_owner,
                config.phase2_retry_delay_seconds,
                reason,
            )
        {
            crate::logging::warn(&format!("local::phase2: fail_phase2_lease error: {fail_err}"));
        }
        bail!("{reason}");
    }

    std::fs::create_dir_all(project_dir)?;
    if !memory_md.is_empty() {
        write_atomic(&project_dir.join("MEMORY.md"), &format!("{memory_md}\n"))?;
    }
    if !summary_md.is_empty() {
        write_atomic(&project_dir.join("memory_summary.md"), &format!("{summary_md}\n"))?;
    }

    // Write generated skills and prune stale skill folders while preserving learned.md.
    // With no generated skills the previous set stays; an empty regeneration must not
    // erase knowledge the project already holds.
    let skills_root = project_dir.join("skills");
    let mut keep_dirs = HashSet::new();
    let mut skills_written = 0usize;
    for (name, body) in &generated_skills {
        keep_dirs.insert(name.clone());
        let skill_file = skills_root.join(name).join("SKILL.md");
        write_atomic(&skill_file, &format!("{body}\n"))?;
        skills_written += 1;
    }
    if !generated_skills.is_empty()
        && skills_root.is_dir()
        && let Ok(entries) = std::fs::read_dir(&skills_root)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && let Some(dir_name) = path.file_name().and_then(|n| n.to_str())
                && !keep_dirs.contains(dir_name)
                && let Err(err) = std::fs::remove_dir_all(&path)
            {
                crate::logging::debug(&format!(
                    "local::phase2: failed removing stale skill dir {}: {err}",
                    path.display()
                ));
            }
        }
    }

    let conn = storage::open_coordinator_db(db_path)?;
    storage::complete_phase2_lease(&conn, &identity.bank_slug, &lease_owner, watermark)?;
    Ok((true, skills_written))
}
