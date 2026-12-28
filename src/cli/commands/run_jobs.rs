use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{
    RunDeadlineExceeded, RunInterrupted, TotalUsage, run_deadline, run_jobs, run_report_provider_name,
    run_single_message_command_capture_with_auto_poke, run_single_message_command_ndjson,
    run_single_message_command_plain_with_auto_poke,
};
use anyhow::Result;

use serde::Serialize;

use crate::background::{BackgroundTaskManager, TaskStatusFile};
use crate::bus::BackgroundTaskStatus;

/// Longest a finished run waits for the summary of its older messages.
const COMPACTION_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize)]
pub(super) struct JobReport {
    task_id: String,
    status: BackgroundTaskStatus,
    exit_code: Option<i32>,
}

pub(super) struct OwnedJobs<'a> {
    manager: &'a BackgroundTaskManager,
    statuses: Vec<JobReport>,
}

impl OwnedJobs<'static> {
    pub(super) fn new() -> Self {
        Self {
            manager: crate::background::global(),
            statuses: Vec::new(),
        }
    }
}

impl OwnedJobs<'_> {
    pub(super) async fn settle(&mut self, session_id: &str) -> Vec<JobReport> {
        let mut finalized = self.manager.subscribe_finalized();
        loop {
            self.refresh(session_id).await;
            if self
                .statuses
                .iter()
                .all(|job| job.status != BackgroundTaskStatus::Running)
            {
                return std::mem::take(&mut self.statuses);
            }
            // Detached jobs can finish without an in-process event.
            let _wake = tokio::time::timeout(Duration::from_secs(1), finalized.recv()).await;
        }
    }

    pub(super) async fn refresh(&mut self, session_id: &str) {
        self.statuses = self
            .manager
            .list_local_for_session(session_id)
            .await
            .into_iter()
            .map(
                |TaskStatusFile {
                     task_id,
                     status,
                     exit_code,
                     ..
                 }| JobReport {
                    task_id,
                    status,
                    exit_code,
                },
            )
            .collect();
    }

    pub(super) fn statuses(&self) -> &[JobReport] {
        &self.statuses
    }
}

/// The prompt a wake starts the next turn with, waiting for the ones still due.
///
/// A run that failed, or submitted the answer its output schema asked for, ends.
pub(super) async fn next_wake(agent: &crate::agent::Agent, wakes: &mut crate::agent::ProcessWakes) -> Option<String> {
    if agent.owes_structured_output() || agent.one_shot_incomplete_failure().is_some() {
        return None;
    }
    wakes.next().await
}

pub(super) fn print_statuses(jobs: &[JobReport]) {
    for job in jobs {
        eprintln!("background job {}: {:?}", job.task_id, job.status);
    }
}
#[derive(Debug, Serialize)]
pub(super) struct RunCommandReport {
    pub(super) session_id: String,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) text: String,
    /// The answer `--output-schema` asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) structured_output: Option<serde_json::Value>,
    /// The last request's usage.
    pub(super) usage: crate::agent::TokenUsage,
    pub(super) total_usage: TotalUsage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) background_jobs: Option<Vec<run_jobs::JobReport>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) a2ui: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(super) approval_requests: std::collections::BTreeMap<String, String>,
}

#[derive(Default)]
pub(in crate::cli) struct RunLimits {
    pub max_time: Option<Duration>,
    pub watch_process_signals: bool,
    pub wait_async: bool,
    pub print_thoughts: bool,
    pub a2ui: bool,
}

pub(in crate::cli) async fn run_single_message_with_agent(
    agent: &mut crate::agent::Agent,
    provider: std::sync::Arc<dyn crate::provider::Provider>,
    message: &str,
    emit_json: bool,
    emit_ndjson: bool,
    limits: RunLimits,
) -> Result<()> {
    let mut wakes = crate::agent::ProcessWakes::start(agent, limits.max_time.is_some());
    let started = std::time::Instant::now();
    let elapsed = AtomicBool::new(false);
    let cancel = agent.graceful_shutdown_signal();
    let mut jobs = limits.wait_async.then(run_jobs::OwnedJobs::new);
    let run_provider = provider.clone();
    let run = async {
        if emit_json {
            let msg_start = agent.messages().len();
            let usage_before = agent.token_usage_totals();
            let (text, approval_requests) = crate::tool::run_approval::capture_receipts(
                agent.session_id().to_string(),
                run_single_message_command_capture_with_auto_poke(agent, message, &mut wakes),
            )
            .await;
            let text = text?;
            if elapsed.load(Ordering::Relaxed) {
                return Ok(());
            }
            if let Some(reason) = agent.one_shot_incomplete_failure() {
                anyhow::bail!(reason);
            }
            let a2ui = super::a2ui_run::collect_a2ui_json_blocks(&agent.messages()[msg_start..]);
            let report = RunCommandReport {
                session_id: agent.session_id().to_string(),
                provider: run_report_provider_name(provider.as_ref(), agent.session_provider_key().as_deref()),
                model: provider.model(),
                text,
                structured_output: agent.take_structured_output().transpose()?,
                usage: agent.last_usage().clone(),
                total_usage: TotalUsage::since(&usage_before, &agent.token_usage_totals()),
                background_jobs: if let Some(jobs) = jobs.as_mut() {
                    Some(jobs.settle(agent.session_id()).await)
                } else {
                    None
                },
                a2ui,
                approval_requests,
            };
            if elapsed.load(Ordering::Relaxed) {
                return Ok(());
            }
            // A closed reader is an error here, so the session below still closes.
            writeln!(std::io::stdout(), "{}", serde_json::to_string_pretty(&report)?)?;
        } else if emit_ndjson {
            run_single_message_command_ndjson(agent, provider, message, &elapsed, &mut wakes, jobs.as_mut()).await?;
        } else {
            let msg_start = agent.messages().len();
            let session_id = agent.session_id().to_string();
            let (ran, held) = crate::tool::run_approval::capture_receipts(session_id, async {
                if agent.owes_structured_output() {
                    // Standard output carries the answer and nothing else.
                    run_single_message_command_capture_with_auto_poke(agent, message, &mut wakes)
                        .await
                        .map(|_| ())
                } else {
                    run_single_message_command_plain_with_auto_poke(
                        agent,
                        message,
                        limits.print_thoughts,
                        &elapsed,
                        &mut wakes,
                    )
                    .await
                }
            })
            .await;
            if !elapsed.load(Ordering::Relaxed) {
                for (request_id, tool) in &held {
                    eprintln!(
                        "Tool '{tool}' waits for approval. Answer with: horon approvals resolve --request-id {request_id} --verdict retry|skip"
                    );
                }
            }
            ran?;
            if !elapsed.load(Ordering::Relaxed)
                && let Some(reason) = agent.one_shot_incomplete_failure()
            {
                anyhow::bail!(reason);
            }
            if !elapsed.load(Ordering::Relaxed)
                && let Some(answer) = agent.take_structured_output()
            {
                writeln!(std::io::stdout(), "{}", answer?)?;
            }
            if !elapsed.load(Ordering::Relaxed) && limits.a2ui {
                super::a2ui_run::print_a2ui_text_cards(&agent.messages()[msg_start..])?;
            }
            if let Some(jobs) = jobs.as_mut() {
                let statuses = jobs.settle(agent.session_id()).await;
                if !elapsed.load(Ordering::Relaxed) {
                    run_jobs::print_statuses(&statuses);
                }
            }
        }
        Ok(())
    };
    let result = if limits.max_time.is_some() || limits.watch_process_signals {
        run_deadline::run_with_limits(
            limits.max_time,
            limits.watch_process_signals,
            &elapsed,
            || cancel.fire(),
            run,
        )
        .await
    } else {
        run.await
    };
    let interrupted = result
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<RunInterrupted>());

    // `Agent::new` and session restore both register this process as the active
    // owner. Unlike the interactive lifecycle, `horon-agent run` has no later quit
    // path to close the session. Finalize after output has been emitted, while
    // returning the original command result unchanged. This prevents a normal
    // one-shot exit from looking like a stale-PID crash on the next startup
    // (issue #988). The process exits right after, so the memory flush is
    // awaited here instead of racing a background task.
    if interrupted.is_some() {
        if tokio::time::timeout(Duration::from_millis(250), agent.flush_memory_before_close())
            .await
            .is_err()
        {
            crate::logging::warn("Memory flush did not finish within the interrupted run's grace period");
        }
    } else {
        if result.is_ok() && agent.compaction_in_flight().await {
            let wait = limits.max_time.map_or(COMPACTION_WAIT, |limit| {
                limit.saturating_sub(started.elapsed()).min(COMPACTION_WAIT)
            });
            eprintln!(
                "Finishing the summary of older messages for the next run (up to {}s, Ctrl-C skips it).",
                wait.as_secs()
            );
            tokio::select! {
                () = agent.finish_background_compaction(wait) => {}
                _signal = horon_agent_platform::signal::wait_for_termination(), if limits.watch_process_signals => {}
            }
        }
        agent.flush_memory_before_close().await;
    }
    agent.mark_closed();
    if let Some(error) = interrupted {
        error.report(agent.session_id(), emit_json, emit_ndjson)?;
    } else if let Some(error) = result
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<RunDeadlineExceeded>())
    {
        if let Some(jobs) = jobs.as_mut() {
            // The cancellation grace period may have changed an earlier snapshot.
            let _finished = tokio::time::timeout(Duration::from_millis(100), jobs.refresh(agent.session_id())).await;
            run_jobs::print_statuses(jobs.statuses());
        }
        error.report(
            agent.session_id(),
            emit_json,
            emit_ndjson,
            jobs.as_ref().map(|jobs| jobs.statuses()),
        )?;
    } else if emit_json && let Err(ref error) = result {
        let report = serde_json::json!({
            "type": "error",
            "session_id": agent.session_id(),
            "provider": run_report_provider_name(run_provider.as_ref(), agent.session_provider_key().as_deref()),
            "model": run_provider.model(),
            "message": format!("{error:#}"),
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{BackgroundTaskManager, BackgroundTaskStatus, Duration, OwnedJobs};
    use crate::background::TaskResult;
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn waits_for_two_owned_jobs_without_waiting_for_another_session() {
        let home = tempfile::tempdir().unwrap();
        let manager = BackgroundTaskManager::with_output_dir(home.path().to_path_buf());
        let release_first = Arc::new(Notify::new());
        let release_second = Arc::new(Notify::new());
        let release_other = Arc::new(Notify::new());
        let spawn = |session: &'static str, release: Arc<Notify>, exit| {
            manager.spawn("test", session, move |_| async move {
                release.notified().await;
                Ok(TaskResult::completed(Some(exit)))
            })
        };
        let first = spawn("owned", release_first.clone(), 0).await.unwrap();
        let second = spawn("owned", release_second.clone(), 7).await.unwrap();
        let other = spawn("other", release_other.clone(), 0).await.unwrap();
        let mut jobs = OwnedJobs {
            manager: &manager,
            statuses: Vec::new(),
        };
        jobs.refresh("owned").await;
        assert_eq!(jobs.statuses().len(), 2);
        assert!(
            jobs.statuses()
                .iter()
                .all(|job| job.status == BackgroundTaskStatus::Running)
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(25), jobs.settle("owned"))
                .await
                .is_err()
        );

        release_first.notify_one();
        release_second.notify_one();
        let output = tokio::time::timeout(Duration::from_secs(5), jobs.settle("owned"))
            .await
            .unwrap();
        let mut delivered: Vec<_> = output.into_iter().map(|job| (job.task_id, job.exit_code)).collect();
        delivered.sort_unstable();
        let mut expected = [(first.task_id, Some(0)), (second.task_id, Some(7))];
        expected.sort_unstable();
        assert_eq!(delivered, expected);
        assert_eq!(
            manager.status(&other.task_id).await.unwrap().status,
            BackgroundTaskStatus::Running
        );
        release_other.notify_one();
        manager
            .wait(&other.task_id, Duration::from_secs(5), false)
            .await
            .unwrap();
    }
}
