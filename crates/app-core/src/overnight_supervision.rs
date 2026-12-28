//! Which overnight runs have a supervisor, and how often it asks for more work.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use horon_agent_time::Timestamp;
use serde_json::json;

use super::{OvernightManifest, OvernightRunStatus, load_manifest, record_event, render_review_html, save_manifest};
use crate::message::ContentBlock;
use crate::session::StoredMessage;

/// How soon a waiting or working supervisor notices a cancellation.
pub(super) const CANCEL_POLL: Duration = Duration::from_secs(2);

/// Turns in a row that did no work before the supervisor waits.
///
/// The continuation prompt asks for a search for other tasks, so the first such
/// turn gets one. After that the same question only spends tokens.
const IDLE_TURNS_BEFORE_WAITING: u32 = 2;
const FIRST_WAIT: Duration = Duration::from_secs(5 * 60);
const LONGEST_WAIT: Duration = Duration::from_secs(30 * 60);

/// How long to wait after `idle_turns` turns in a row that did no work.
pub(super) fn wait_after(idle_turns: u32) -> Option<Duration> {
    let doublings = idle_turns.checked_sub(IDLE_TURNS_BEFORE_WAITING)?;
    Some((FIRST_WAIT * 2_u32.saturating_pow(doublings.min(8))).min(LONGEST_WAIT))
}

/// Whether the messages a turn added hold a tool call.
pub(super) fn did_work(added: &[StoredMessage]) -> bool {
    added
        .iter()
        .flat_map(|message| &message.content)
        .any(|block| matches!(block, ContentBlock::ToolUse { .. }))
}

pub(super) fn cancel_requested(run_id: &str) -> anyhow::Result<bool> {
    Ok(load_manifest(run_id)?.status == OvernightRunStatus::CancelRequested)
}

/// Sleep until `until`, or until the run is cancelled.
pub(super) async fn wait(run_id: &str, until: Timestamp) -> anyhow::Result<()> {
    while Timestamp::now() < until && !cancel_requested(run_id)? {
        tokio::time::sleep(CANCEL_POLL).await;
    }
    Ok(())
}

/// End the commands that the stopped turn of a cancelled run left behind.
///
/// A turn that ends early hands its command to the background, so that it
/// survives a reload of the server.
pub(super) async fn end_commands(manifest: &OvernightManifest) {
    let tasks = crate::background::global();
    for task in tasks.persisted_detached_running_tasks_for_session(&manifest.coordinator_session_id) {
        if let Err(error) = tasks.cancel(&task.task_id).await {
            crate::logging::warn(&format!("could not end background task {}: {error}", task.task_id));
        }
    }
}

/// The runs a supervisor of this process works on.
static SUPERVISED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn supervised() -> MutexGuard<'static, HashSet<String>> {
    SUPERVISED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks a run as supervised until dropped.
pub(super) struct Supervision(String);

pub(super) fn supervise(run_id: &str) -> Supervision {
    supervised().insert(run_id.to_string());
    Supervision(run_id.to_string())
}

impl Drop for Supervision {
    fn drop(&mut self) {
        supervised().remove(&self.0);
    }
}

/// Change the stored manifest of a run.
///
/// The supervisor and a command such as cancel write the same file, so each
/// change starts from the newest one.
pub(super) fn update_manifest(
    manifest: &OvernightManifest,
    change: impl FnOnce(&mut OvernightManifest),
) -> anyhow::Result<OvernightManifest> {
    static CHANGES: Mutex<()> = Mutex::new(());
    let _one_at_a_time = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut updated = load_manifest(&manifest.run_id).unwrap_or_else(|_| manifest.clone());
    change(&mut updated);
    save_manifest(&updated)?;
    Ok(updated)
}

/// Ask the supervisor of an active run to stop.
pub fn request_cancel(manifest: &OvernightManifest) -> anyhow::Result<OvernightManifest> {
    if !manifest.status.is_active() {
        return Ok(manifest.clone());
    }
    let updated = update_manifest(manifest, |manifest| {
        if manifest.status.is_active() {
            manifest.status = OvernightRunStatus::CancelRequested;
            manifest.cancel_requested_at = Some(Timestamp::now());
        }
    })?;
    record_event(
        &updated,
        "cancel_requested",
        "User requested overnight cancellation".to_string(),
        json!({}),
        true,
    )?;
    render_review_html(&updated)?;
    Ok(updated)
}

/// End a run whose supervisor is gone.
///
/// The supervisor lives in the server. A server that restarted left the run as
/// `running` for good, which also refused every new run of the session.
pub fn settle_lost_run(manifest: OvernightManifest) -> anyhow::Result<OvernightManifest> {
    let has_supervisor = manifest.coordinator_session_id == manifest.parent_session_id
        || supervised().contains(&manifest.run_id)
        || (manifest.process_id != std::process::id() && horon_agent_platform::is_process_running(manifest.process_id));
    if !manifest.status.is_active() || has_supervisor {
        return Ok(manifest);
    }
    let ended = update_manifest(&manifest, |manifest| {
        manifest.status = if manifest.status == OvernightRunStatus::CancelRequested {
            OvernightRunStatus::Cancelled
        } else {
            OvernightRunStatus::Failed
        };
        manifest.completed_at = Some(manifest.last_activity_at);
    })?;
    record_event(
        &ended,
        "run_lost",
        "The server that ran this overnight run ended, and the run with it".to_string(),
        json!({}),
        false,
    )?;
    render_review_html(&ended)?;
    Ok(ended)
}

#[cfg(test)]
#[path = "overnight_supervision_tests.rs"]
mod tests;
