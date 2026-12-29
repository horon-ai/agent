#[path = "overnight_handoff.rs"]
mod handoff_trigger;
#[path = "overnight_supervision.rs"]
mod supervision;

pub use supervision::{request_cancel, settle_lost_run};

use crate::agent::Agent;
use crate::provider::Provider;
use crate::session::{Session, SessionStatus};
use crate::storage;
use crate::tool::Registry;
use anyhow::{Context, Result};
use horon_agent_time::{Duration as ChronoDuration, Timestamp};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use horon_agent_overnight_core::{
    GitSnapshot, OVERNIGHT_VERSION, OvernightCommand, OvernightDuration, OvernightEvent, OvernightManifest,
    OvernightPreflight, OvernightProgressCard, OvernightRunStatus, OvernightTaskCard, OvernightTaskCardAfter,
    OvernightTaskCardBefore, OvernightTaskCardSummary, OvernightTaskCardValidation, OvernightTaskStatusCounts,
    ResourceSnapshot, UsageLimitSnapshot, UsageProjection, UsageProviderSnapshot, build_continuation_prompt,
    build_coordinator_prompt, build_final_wrapup_prompt, build_handoff_ready_prompt, build_morning_report_prompt,
    build_post_wake_continuation_prompt, build_progress_card_from_parts, build_review_html,
    build_visible_current_session_prompt, event_class, format_log_markdown_from_events, format_minutes,
    format_status_markdown_from_summary, git_summary, html_escape, overnight_usage, parse_duration,
    parse_overnight_command, preflight_summary, prompt_event_summary, render_task_cards_html, resource_summary,
    summarize_task_cards_slice, task_card_title, task_card_validated, task_status_bucket,
};

const RESOURCE_SAMPLE_INTERVAL: Duration = Duration::from_secs(5 * 60);
const LONG_TURN_NOTICE_INTERVAL: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone)]
pub struct OvernightLaunch {
    pub manifest: OvernightManifest,
    /// Initial coordinator prompt to enqueue in the visible launching session.
    /// When present, the TUI should run this as a normal user turn so tool calls,
    /// spawned agents, and streaming output are visible like any other session.
    pub initial_prompt: Option<String>,
}

pub struct OvernightStartOptions {
    pub duration: OvernightDuration,
    pub mission: Option<String>,
    pub parent_session: Session,
    pub provider: Arc<dyn Provider>,
    pub registry: Registry,
    pub working_dir: Option<PathBuf>,
    /// When true, run the overnight coordinator in the session that launched
    /// `/overnight` instead of forking an invisible child transcript.
    pub use_current_session: bool,
}

pub fn start_overnight_run(options: OvernightStartOptions) -> Result<OvernightLaunch> {
    let run_id = crate::id::new_id("overnight");
    let started_at = Timestamp::now();
    let duration = ChronoDuration::minutes(options.duration.minutes as i64);
    let target_wake_at = started_at + duration;
    let handoff_ready_at = target_wake_at - ChronoDuration::minutes(30).min(duration / 4);
    let post_wake_grace_until = target_wake_at + ChronoDuration::hours(2);
    let run_dir = run_dir(&run_id)?;
    let events_path = run_dir.join("events.jsonl");
    let human_log_path = run_dir.join("run.log");
    let review_path = run_dir.join("review.html");
    let review_notes_path = run_dir.join("review-notes.md");
    let preflight_path = run_dir.join("preflight.json");
    let task_cards_dir = run_dir.join("task-cards");
    let issue_drafts_dir = run_dir.join("issue-drafts");
    let validation_dir = run_dir.join("validation");
    std::fs::create_dir_all(&task_cards_dir)?;
    std::fs::create_dir_all(&issue_drafts_dir)?;
    std::fs::create_dir_all(&validation_dir)?;

    let mut child = if options.use_current_session {
        options.parent_session.clone()
    } else {
        create_coordinator_session(&options.parent_session, &options.mission)?
    };
    if let Some(working_dir) = options.working_dir.as_ref() {
        child.working_dir = Some(working_dir.to_string_lossy().to_string());
    }
    child.model = Some(options.provider.model());
    let coordinator_session_id = child.id.clone();
    let coordinator_session_name = child.display_name().to_string();
    if !options.use_current_session {
        child.status = SessionStatus::Closed;
    }
    child.save()?;
    if !options.use_current_session {
        crate::i18n::inherit_session_language(&options.parent_session.id, &coordinator_session_id);
        crate::timezone::inherit_session_timezone(&options.parent_session.id, &coordinator_session_id);
        crate::persona_session::inherit_session_persona(
            &options.parent_session.id,
            &coordinator_session_id,
            crate::persona::RenderMode::Full,
        );
    }

    if !options.use_current_session
        && let Ok(todos) = crate::todo::load_todos(&options.parent_session.id)
    {
        let _ = crate::todo::save_todos(&coordinator_session_id, &todos);
    }

    let manifest = OvernightManifest {
        version: OVERNIGHT_VERSION,
        run_id: run_id.clone(),
        parent_session_id: options.parent_session.id.clone(),
        coordinator_session_id: coordinator_session_id.clone(),
        coordinator_session_name,
        started_at,
        target_wake_at,
        handoff_ready_at,
        post_wake_grace_until,
        morning_report_posted_at: None,
        completed_at: None,
        cancel_requested_at: None,
        status: OvernightRunStatus::Running,
        mission: options.mission.clone(),
        working_dir: child.working_dir.clone(),
        provider_name: options.provider.name().to_string(),
        model: options.provider.model(),
        max_agents_guidance: 2,
        process_id: std::process::id(),
        run_dir,
        events_path,
        human_log_path,
        review_path,
        review_notes_path,
        preflight_path,
        task_cards_dir,
        issue_drafts_dir,
        validation_dir,
        last_activity_at: started_at,
    };

    save_manifest(&manifest)?;
    write_initial_review_notes(&manifest)?;
    write_task_card_schema(&manifest)?;
    record_event(
        &manifest,
        "run_started",
        format!(
            "Started overnight run for {} (target wake: {})",
            format_minutes(options.duration.minutes),
            manifest.target_wake_at.to_rfc3339()
        ),
        json!({
            "mission": manifest.mission,
            "parent_session_id": manifest.parent_session_id,
            "coordinator_session_id": manifest.coordinator_session_id,
            "review_path": manifest.review_path,
        }),
        true,
    )?;
    render_review_html(&manifest)?;

    let initial_prompt = if options.use_current_session {
        Some(build_visible_current_session_prompt(&manifest))
    } else {
        spawn_supervisor(manifest.clone(), child, options.provider, options.registry);
        None
    };

    Ok(OvernightLaunch {
        manifest,
        initial_prompt,
    })
}

fn create_coordinator_session(parent: &Session, mission: &Option<String>) -> Result<Session> {
    let title = Some(match mission {
        Some(mission) => format!(
            "Overnight: {}",
            crate::util::truncate_str(mission.lines().next().map_or("", str::trim_end), 48)
        ),
        None => "Overnight coordinator".to_string(),
    });
    let mut child = Session::create(Some(parent.id.clone()), title);
    child.inherit_history(parent)?;
    child.inherit_choices(parent);
    child.inherit_cache_root(parent);
    child.compaction = parent.compaction.clone();
    child.provider_key = parent.provider_key.clone();
    child.route_api_method = parent.route_api_method.clone();
    child.autoreview_enabled = Some(false);
    child.autojudge_enabled = Some(false);
    child.working_dir = parent.working_dir.clone();
    child.provider_session_id = None;
    Ok(child)
}

fn spawn_supervisor(manifest: OvernightManifest, child: Session, provider: Arc<dyn Provider>, registry: Registry) {
    let supervision = supervision::supervise(&manifest.run_id);
    let fut = async move {
        let _supervision = supervision;
        if let Err(err) = run_supervisor(manifest.clone(), child, provider, registry).await {
            let failed = format!("Overnight supervisor failed: {}", crate::util::format_error_chain(&err));
            if let Err(error) = mark_completed(&manifest, OvernightRunStatus::Failed, &failed) {
                crate::logging::error(&format!("{failed}; its record could not be written: {error}"));
            }
        }
    };

    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::spawn(fut);
    } else {
        match crate::off_runtime::handle() {
            Ok(handle) => drop(handle.spawn(fut)),
            Err(err) => crate::logging::error(&format!("Failed to start overnight supervisor: {err}")),
        }
    }
}

async fn run_supervisor(
    manifest: OvernightManifest,
    child: Session,
    provider: Arc<dyn Provider>,
    registry: Registry,
) -> Result<()> {
    record_event(
        &manifest,
        "preflight_started",
        "Collecting overnight usage/resource/git preflight".to_string(),
        json!({}),
        true,
    )?;
    let preflight = gather_preflight(&manifest).await;
    storage::write_json(&manifest.preflight_path, &preflight)?;
    record_event(
        &manifest,
        "preflight_completed",
        preflight_summary(&preflight),
        serde_json::to_value(&preflight).unwrap_or_else(|_| json!({})),
        true,
    )?;
    render_review_html(&manifest)?;

    let mut agent = Agent::new_with_session(provider, registry, child, None);
    let mut next_prompt = build_coordinator_prompt(&manifest, &preflight);
    let handoff_stop = std::sync::atomic::AtomicBool::new(false);
    let mut handoff_notice_sent = false;
    let mut morning_report_prompt_sent = false;
    let mut post_wake_prompt_sent = false;
    let mut final_wrapup_prompt_sent = false;
    let mut a_turn_succeeded = false;
    let mut idle_turns = 0_u32;

    loop {
        let current = load_manifest(&manifest.run_id)?;
        if matches!(current.status, OvernightRunStatus::CancelRequested) {
            handoff_stop.store(true, std::sync::atomic::Ordering::SeqCst);
            record_event(
                &current,
                "run_cancel_acknowledged",
                "Cancellation requested; stopping before next coordinator turn".to_string(),
                json!({}),
                true,
            )?;
            mark_completed(&current, OvernightRunStatus::Cancelled, "Cancelled before next turn")?;
            break;
        }

        let now = Timestamp::now();
        let handoff = || agent.request_handoff_compaction(&handoff_stop);
        if let Some(prompt) = handoff_trigger::ready_pass(&current, handoff_notice_sent, now, handoff)? {
            next_prompt = prompt;
            handoff_notice_sent = true;
        }

        record_event(
            &current,
            "coordinator_turn_started",
            prompt_event_summary(&next_prompt),
            json!({ "prompt_preview": crate::util::truncate_str(&next_prompt, 600) }),
            true,
        )?;
        render_review_html(&current)?;

        let messages_before = agent.messages().len();
        let turn = run_turn_monitored(&mut agent, &current, &next_prompt).await;
        let after_turn = load_manifest(&manifest.run_id)?;
        if after_turn.status == OvernightRunStatus::CancelRequested {
            handoff_stop.store(true, std::sync::atomic::Ordering::SeqCst);
            supervision::end_commands(&after_turn).await;
            mark_completed(
                &after_turn,
                OvernightRunStatus::Cancelled,
                "Cancelled during a coordinator turn",
            )?;
            break;
        }
        // Compaction can shorten the list, and it follows a turn that worked.
        let did_work = agent
            .messages()
            .get(messages_before..)
            .is_none_or(supervision::did_work);
        match turn {
            Ok(output) => {
                a_turn_succeeded = true;
                idle_turns = if did_work { 0 } else { idle_turns + 1 };
                record_event(
                    &after_turn,
                    "coordinator_turn_completed",
                    "Coordinator turn completed".to_string(),
                    json!({ "output_preview": crate::util::truncate_str(&output, 4000) }),
                    true,
                )?;
            }
            // A provider that fails for a while must not end the night's work. One
            // that never answered will not, and neither will one after the wake time.
            Err(error) if a_turn_succeeded && Timestamp::now() < after_turn.target_wake_at => {
                idle_turns = idle_turns.max(1) + 1;
                record_event(
                    &after_turn,
                    "coordinator_turn_failed",
                    format!("Coordinator turn failed: {error}"),
                    json!({ "error": crate::util::format_error_chain(&error) }),
                    true,
                )?;
            }
            Err(error) => return Err(error),
        }
        render_review_html(&after_turn)?;

        if let Some(pause) = supervision::wait_after(idle_turns)
            && Timestamp::now() < after_turn.target_wake_at
        {
            let mut until =
                (Timestamp::now() + ChronoDuration::seconds(pause.as_secs() as i64)).min(after_turn.target_wake_at);
            if !handoff_notice_sent {
                until = until.min(after_turn.handoff_ready_at.max(Timestamp::now()));
            }
            let wait = until - Timestamp::now();
            record_event(
                &after_turn,
                "waiting",
                format!(
                    "Nothing was done in the last {idle_turns} turns; the next one starts in {}",
                    format_minutes((wait.whole_seconds().max(0) as u32).div_ceil(60))
                ),
                json!({ "until": until }),
                false,
            )?;
            supervision::wait(&manifest.run_id, until).await?;
        }

        let now = Timestamp::now();
        if now >= after_turn.target_wake_at {
            if !morning_report_prompt_sent && after_turn.morning_report_posted_at.is_none() {
                let updated = supervision::update_manifest(&after_turn, |manifest| {
                    manifest.morning_report_posted_at = Some(now);
                })?;
                record_event(
                    &updated,
                    "morning_report_requested",
                    "Target wake time reached; requesting morning report".to_string(),
                    json!({ "target_wake_at": updated.target_wake_at }),
                    true,
                )?;
                next_prompt = build_morning_report_prompt(&updated);
                morning_report_prompt_sent = true;
                continue;
            }

            if post_wake_prompt_sent && idle_turns > 0 {
                mark_completed(
                    &after_turn,
                    OvernightRunStatus::Completed,
                    "The morning report is posted and nothing is in progress",
                )?;
                break;
            }

            if now < after_turn.post_wake_grace_until {
                post_wake_prompt_sent = true;
                record_event(
                    &after_turn,
                    "post_wake_continuation",
                    "Morning report is posted; allowing bounded post-wake continuation".to_string(),
                    json!({ "post_wake_grace_until": after_turn.post_wake_grace_until }),
                    true,
                )?;
                next_prompt = build_post_wake_continuation_prompt(&after_turn);
                continue;
            }

            if !final_wrapup_prompt_sent {
                record_event(
                    &after_turn,
                    "post_wake_grace_expired",
                    "Post-wake grace window expired; requesting final wrap-up".to_string(),
                    json!({ "post_wake_grace_until": after_turn.post_wake_grace_until }),
                    true,
                )?;
                next_prompt = build_final_wrapup_prompt(&after_turn);
                final_wrapup_prompt_sent = true;
                continue;
            }

            mark_completed(
                &after_turn,
                OvernightRunStatus::Completed,
                "Morning report turn completed",
            )?;
            break;
        }

        next_prompt = build_continuation_prompt(&after_turn);
    }

    Ok(())
}

async fn run_turn_monitored(agent: &mut Agent, manifest: &OvernightManifest, prompt: &str) -> Result<String> {
    let started = Timestamp::now();
    let mut sample_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + RESOURCE_SAMPLE_INTERVAL,
        RESOURCE_SAMPLE_INTERVAL,
    );
    sample_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut long_notice_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + LONG_TURN_NOTICE_INTERVAL,
        LONG_TURN_NOTICE_INTERVAL,
    );
    long_notice_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let stop = agent.graceful_shutdown_signal();
    let run_future = agent.run_once_capture(prompt);
    tokio::pin!(run_future);

    loop {
        tokio::select! {
            () = tokio::time::sleep(supervision::CANCEL_POLL), if !stop.is_set() => {
                if supervision::cancel_requested(&manifest.run_id)? {
                    stop.fire();
                }
            }
            result = &mut run_future => return result,
            _ = sample_interval.tick() => {
                let snapshot = gather_resource_snapshot(manifest.working_dir.as_deref().map(Path::new));
                let _ = record_event(
                    manifest,
                    "resource_sample",
                    resource_summary(&snapshot),
                    serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({})),
                    false,
                );
                let _ = render_review_html(manifest);
            }
            _ = long_notice_interval.tick() => {
                let elapsed = (Timestamp::now() - started).whole_minutes().max(0);
                let _ = record_event(
                    manifest,
                    "coordinator_turn_still_running",
                    format!("Coordinator turn still running after {}m", elapsed),
                    json!({ "elapsed_minutes": elapsed }),
                    true,
                );
                let _ = render_review_html(manifest);
            }
        }
    }
}

async fn gather_preflight(manifest: &OvernightManifest) -> OvernightPreflight {
    let usage_reports = crate::usage::fetch_all_provider_usage().await;
    let usage = build_usage_projection(&usage_reports, manifest);
    let resources = gather_resource_snapshot(manifest.working_dir.as_deref().map(Path::new));
    let git = gather_git_snapshot(manifest.working_dir.as_deref().map(Path::new));
    OvernightPreflight {
        captured_at: Timestamp::now(),
        usage,
        resources,
        git,
    }
}

fn build_usage_projection(reports: &[crate::usage::ProviderUsage], manifest: &OvernightManifest) -> UsageProjection {
    let providers: Vec<UsageProviderSnapshot> = reports
        .iter()
        .map(|provider| UsageProviderSnapshot {
            provider_name: provider.provider_name.clone(),
            hard_limit_reached: provider.hard_limit_reached,
            error: provider.error.clone(),
            limits: provider
                .limits
                .iter()
                .map(|limit| UsageLimitSnapshot {
                    name: limit.name.clone(),
                    usage_percent: limit.usage_percent,
                    resets_at: limit.resets_at.clone(),
                })
                .collect(),
            extra_info: provider.extra_info.clone(),
        })
        .collect();

    let max_usage = providers
        .iter()
        .flat_map(|provider| provider.limits.iter().map(|limit| limit.usage_percent))
        .fold(None::<f32>, |acc, value| Some(acc.unwrap_or(value).max(value)));
    let hard_limit = providers.iter().any(|provider| provider.hard_limit_reached);
    let has_errors = providers.iter().any(|provider| provider.error.is_some());
    let hours = (manifest.target_wake_at - manifest.started_at).whole_minutes().max(1) as f32 / 60.0;
    let delta_min = (hours * 3.0).min(35.0);
    let delta_max = (hours * 7.0 * manifest.max_agents_guidance as f32 / 2.0).min(75.0);
    let projected_end_min = max_usage.map(|current| (current + delta_min).min(100.0));
    let projected_end_max = max_usage.map(|current| (current + delta_max).min(100.0));

    let risk = if hard_limit || projected_end_max.is_some_and(|value| value >= 95.0) {
        "high"
    } else if projected_end_max.is_some_and(|value| value >= 80.0) || has_errors {
        "medium"
    } else if max_usage.is_some() {
        "low"
    } else {
        "unknown"
    }
    .to_string();

    let confidence = if max_usage.is_some() && !has_errors {
        "medium"
    } else {
        "low"
    }
    .to_string();

    let mut notes = Vec::new();
    if providers.is_empty() {
        notes.push("No connected-provider usage reports were available; projection is heuristic.".to_string());
    } else {
        notes.push(
            "Projection uses provider usage percentages plus a conservative overnight burn-rate heuristic.".to_string(),
        );
    }
    notes.push(
        "This is a warning only; the run starts regardless and should adapt concurrency conservatively.".to_string(),
    );

    UsageProjection {
        captured_at: Timestamp::now(),
        risk,
        confidence,
        projected_delta_min_percent: max_usage.map(|_| delta_min),
        projected_delta_max_percent: max_usage.map(|_| delta_max),
        projected_end_min_percent: projected_end_min,
        projected_end_max_percent: projected_end_max,
        providers,
        notes,
    }
}

pub fn gather_resource_snapshot(working_dir: Option<&Path>) -> ResourceSnapshot {
    let facts = horon_agent_platform::host_resources(working_dir);
    let memory_used_percent = facts
        .memory_total_mb
        .zip(facts.memory_available_mb)
        .and_then(|(total, available)| {
            if total == 0 {
                None
            } else {
                Some(((total.saturating_sub(available)) as f32 / total as f32) * 100.0)
            }
        });

    ResourceSnapshot {
        captured_at: Timestamp::now(),
        memory_total_mb: facts.memory_total_mb,
        memory_available_mb: facts.memory_available_mb,
        memory_used_percent,
        swap_total_mb: facts.swap_total_mb,
        swap_free_mb: facts.swap_free_mb,
        load_one: facts.load_one,
        cpu_count: facts.cpu_count,
        battery_percent: facts.battery_percent,
        battery_status: facts.battery_status,
        disk_available_gb: facts.disk_available_gb,
        unavailable: facts.unavailable.iter().map(|name| name.to_string()).collect(),
    }
}

pub fn gather_git_snapshot(working_dir: Option<&Path>) -> GitSnapshot {
    let captured_at = Timestamp::now();
    let dir = working_dir.unwrap_or_else(|| Path::new("."));
    let branch = run_git(dir, &["branch", "--show-current"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    match run_git(dir, &["status", "--short"]) {
        Ok(status) => {
            let dirty_summary: Vec<String> = status
                .lines()
                .filter(|line| !line.trim().is_empty())
                .take(20)
                .map(str::to_string)
                .collect();
            let dirty_count = status.lines().filter(|line| !line.trim().is_empty()).count();
            GitSnapshot {
                captured_at,
                branch,
                dirty_count: Some(dirty_count),
                dirty_summary,
                error: None,
            }
        }
        Err(error) => GitSnapshot {
            captured_at,
            branch,
            dirty_count: None,
            dirty_summary: Vec::new(),
            error: Some(error),
        },
    }
}

fn run_git(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|err| format!("failed to run git {}: {}", args.join(" "), err))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

pub fn overnight_root_dir() -> Result<PathBuf> {
    Ok(storage::horon_agent_dir()?.join("overnight"))
}

pub fn runs_dir() -> Result<PathBuf> {
    Ok(overnight_root_dir()?.join("runs"))
}

pub fn run_dir(run_id: &str) -> Result<PathBuf> {
    Ok(runs_dir()?.join(run_id))
}

pub fn manifest_path(run_id: &str) -> Result<PathBuf> {
    Ok(run_dir(run_id)?.join("manifest.json"))
}

pub fn save_manifest(manifest: &OvernightManifest) -> Result<()> {
    storage::write_json(&manifest_path(&manifest.run_id)?, manifest)
}

pub fn load_manifest(run_id: &str) -> Result<OvernightManifest> {
    storage::read_json(&manifest_path(run_id)?)
}

pub fn latest_manifest() -> Result<Option<OvernightManifest>> {
    let dir = runs_dir()?;
    if !dir.exists() {
        return Ok(None);
    }
    let mut manifests = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path().join("manifest.json");
        if path.exists()
            && let Ok(manifest) = storage::read_json::<OvernightManifest>(&path)
        {
            manifests.push(manifest);
        }
    }
    manifests.sort_by_key(|manifest| manifest.started_at);
    Ok(manifests.pop())
}

pub fn cancel_latest_run() -> Result<OvernightManifest> {
    request_cancel(&latest_manifest()?.context("No overnight runs found")?)
}

pub fn read_events(manifest: &OvernightManifest) -> Result<Vec<OvernightEvent>> {
    if !manifest.events_path.exists() {
        return Ok(Vec::new());
    }
    let contents = std::fs::read_to_string(&manifest.events_path)?;
    Ok(contents
        .lines()
        .filter_map(|line| serde_json::from_str::<OvernightEvent>(line).ok())
        .collect())
}

pub fn read_task_cards(manifest: &OvernightManifest) -> Result<Vec<OvernightTaskCard>> {
    if !manifest.task_cards_dir.exists() {
        return Ok(Vec::new());
    }

    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&manifest.task_cards_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() {
            continue;
        }
        let file_name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if file_name.starts_with('_') || path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        paths.push(path);
    }
    paths.sort();

    let mut cards = Vec::new();
    for path in paths {
        let Ok(contents) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(mut parsed) = serde_json::from_str::<Vec<OvernightTaskCard>>(&contents) {
            cards.append(&mut parsed);
        } else if let Ok(card) = serde_json::from_str::<OvernightTaskCard>(&contents) {
            cards.push(card);
        }
    }

    cards.retain(|card| !card.title.trim().is_empty() || !card.id.trim().is_empty());
    cards.sort_by(|a, b| {
        a.updated_at
            .cmp(&b.updated_at)
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.title.cmp(&b.title))
    });
    Ok(cards)
}

pub fn summarize_task_cards(manifest: &OvernightManifest) -> OvernightTaskCardSummary {
    summarize_task_cards_slice(&read_task_cards(manifest).unwrap_or_default())
}

pub fn format_progress_card_content(manifest: &OvernightManifest) -> Result<String> {
    Ok(serde_json::to_string(&build_progress_card(manifest))?)
}

pub fn latest_progress_card_content() -> Result<Option<String>> {
    latest_manifest()?
        .map(|manifest| format_progress_card_content(&manifest))
        .transpose()
}

pub fn build_progress_card(manifest: &OvernightManifest) -> OvernightProgressCard {
    let events = read_events(manifest).unwrap_or_default();
    let preflight = read_preflight(manifest);
    let task_cards = read_task_cards(manifest).unwrap_or_default();
    build_progress_card_from_parts(manifest, &events, preflight.as_ref(), &task_cards, Timestamp::now())
}

fn read_preflight(manifest: &OvernightManifest) -> Option<OvernightPreflight> {
    if !manifest.preflight_path.exists() {
        return None;
    }
    storage::read_json(&manifest.preflight_path).ok()
}

/// The `HH:MM:SS` UTC clock an overnight event carries in the human-readable log.
///
/// The event's own stored calendar, so a record written on a leap second prints
/// `:60` on the `:59` second's date instead of moving into the next minute.
fn overnight_event_stamp(at: Timestamp) -> String {
    let utc = at.calendar_utc();
    format!("{:02}:{:02}:{:02}", utc.hour, utc.minute, utc.second)
}

pub fn record_event(
    manifest: &OvernightManifest,
    kind: &str,
    summary: String,
    details: Value,
    meaningful: bool,
) -> Result<()> {
    let event = OvernightEvent {
        timestamp: Timestamp::now(),
        run_id: manifest.run_id.clone(),
        session_id: Some(manifest.coordinator_session_id.clone()),
        kind: kind.to_string(),
        summary: summary.clone(),
        details,
        meaningful,
    };

    if let Some(parent) = manifest.events_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut events = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&manifest.events_path)?;
    writeln!(events, "{}", serde_json::to_string(&event)?)?;

    if let Some(parent) = manifest.human_log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut human = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&manifest.human_log_path)?;
    writeln!(
        human,
        "{} [{}] {}",
        overnight_event_stamp(event.timestamp),
        event.kind,
        summary
    )?;

    if meaningful
        && let Err(error) = supervision::update_manifest(manifest, |manifest| {
            manifest.last_activity_at = event.timestamp;
        })
    {
        crate::logging::warn(&format!(
            "overnight run {}: could not store its last activity: {error}",
            manifest.run_id
        ));
    }

    Ok(())
}

fn mark_completed(manifest: &OvernightManifest, status: OvernightRunStatus, summary: &str) -> Result<()> {
    let updated = supervision::update_manifest(manifest, |manifest| {
        manifest.status = status;
        manifest.completed_at = Some(Timestamp::now());
        manifest.last_activity_at = Timestamp::now();
    })?;
    let kind = if updated.status == OvernightRunStatus::Failed {
        "run_failed"
    } else {
        "run_completed"
    };
    record_event(
        &updated,
        kind,
        summary.to_string(),
        json!({ "status": updated.status.label() }),
        true,
    )?;
    render_review_html(&updated)?;
    Ok(())
}

pub fn format_status_markdown(manifest: &OvernightManifest) -> String {
    let task_summary = summarize_task_cards(manifest);
    let timezone = crate::timezone::effective_session_timezone(&manifest.parent_session_id);
    format_status_markdown_from_summary(manifest, &task_summary, Timestamp::now(), timezone)
}

pub fn format_log_markdown(manifest: &OvernightManifest, max_lines: usize) -> String {
    let events = read_events(manifest).unwrap_or_default();
    let timezone = crate::timezone::effective_session_timezone(&manifest.parent_session_id);
    format_log_markdown_from_events(manifest, &events, max_lines, timezone)
}

fn write_initial_review_notes(manifest: &OvernightManifest) -> Result<()> {
    if manifest.review_notes_path.exists() {
        return Ok(());
    }
    let content = format!(
        "# Overnight review notes\n\nRun: `{}`\nCoordinator session: `{}`\nTarget wake time: `{}`\n\nThe coordinator must keep this file useful as the run progresses. Required sections for each meaningful task:\n\n## Executive summary\n\n- Status: running\n- Current task: not started\n- Verified fixes: 0\n- Issue drafts/posts: 0\n- Repo risk: unknown\n\n## Task reviews\n\nFor each task, include:\n\n### Task: <title>\n\n- Source: user request / GH issue / static analysis / failing test / code quality\n- Why chosen:\n- Verifiability:\n- Risk:\n- Outcome:\n\n#### Before\n\n- Observed behavior or code state:\n- Reproduction/evidence:\n\n#### After\n\n- Changed behavior or code state:\n- Validation run:\n- Files changed:\n\n## Decisions and skipped work\n\nRecord tasks considered but skipped, with reasons.\n\n## Open questions and next steps\n\nRecord user decisions needed and safe continuation options.\n",
        manifest.run_id,
        manifest.coordinator_session_id,
        manifest.target_wake_at.to_rfc3339(),
    );
    write_text_file(&manifest.review_notes_path, &content)
}

fn write_task_card_schema(manifest: &OvernightManifest) -> Result<()> {
    let schema_path = manifest.task_cards_dir.join("task-card-schema.md");
    if schema_path.exists() {
        return Ok(());
    }
    let content = r#"# Overnight task-card schema

Create one `*.json` file per meaningful task. Keep it current while you work. The generated review page and TUI progress card read these files continuously.

Required spirit: make the morning review objectively useful. Each completed or important attempted task should show why it was selected, what was true before, what changed after, and exactly how it was validated.

```json
{
  "id": "task-001",
  "title": "Fix deterministic provider reload timeout",
  "status": "active | completed | blocked | deferred | failed | skipped",
  "priority": "high | medium | low",
  "source": "GH issue | failing test | static analysis | code quality | user request",
  "why_selected": "Objective, bounded, high-confidence reason for choosing this task.",
  "verifiability": "How we can prove the problem and prove the fix.",
  "risk": "low | medium | high",
  "outcome": "Concise final outcome or current state.",
  "before": {
    "problem": "Observed bug/code state before work.",
    "evidence": ["validation/task-001-before.txt"]
  },
  "after": {
    "change": "Changed behavior or code state after work.",
    "files_changed": ["src/example.rs"],
    "evidence": ["validation/task-001-after.txt"]
  },
  "validation": {
    "commands": ["cargo test provider_reload"],
    "result": "passed",
    "evidence": ["validation/task-001-test.txt"]
  },
  "followups": ["Optional remaining safe next step"],
  "updated_at": "2026-05-01T08:00:00Z"
}
```

Notes:
- Use `active` for the task currently being worked.
- Use `completed` only when validation evidence exists or the task is intentionally documentation/issue-draft only.
- Use `blocked` when user input, credentials, external access, or taste is required.
- Use `deferred` or `skipped` when a task was considered but not pursued.
"#;
    write_text_file(&schema_path, content)
}

pub fn render_review_html(manifest: &OvernightManifest) -> Result<()> {
    let events = read_events(manifest).unwrap_or_default();
    let notes = std::fs::read_to_string(&manifest.review_notes_path).unwrap_or_else(|_| {
        "# Overnight review notes

Coordinator has not written notes yet."
            .to_string()
    });
    let preflight = if manifest.preflight_path.exists() {
        std::fs::read_to_string(&manifest.preflight_path).unwrap_or_default()
    } else {
        String::new()
    };
    let task_cards = read_task_cards(manifest).unwrap_or_default();
    let html = build_review_html(manifest, &events, &notes, &preflight, &task_cards);
    write_text_file(&manifest.review_path, &html)
}

fn write_text_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    Ok(())
}
