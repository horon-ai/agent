use crate::protocol::ReloadRecoveryDirective;
use anyhow::Result;
use horon_agent_time::{Duration as TimeDelta, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// The same window as [`PENDING_RECORD_MAX_AGE`], in the unit instant
/// arithmetic takes.
const PENDING_RECORD_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;
const PENDING_RECORD_MAX_AGE: Duration = Duration::from_secs(PENDING_RECORD_MAX_AGE_SECS as u64);

/// Context saved before a server reload, restored after restart.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReloadContext {
    /// What the agent was working on (user-provided or auto-detected)
    pub task_context: Option<String>,
    /// Version before reload
    pub version_before: String,
    /// New version (target)
    pub version_after: String,
    /// Session ID
    pub session_id: String,
    /// Timestamp
    pub timestamp: String,
}

/// Consume a reload-context file. The context has already been read into
/// memory, so a missing file is expected; any other failure is logged rather
/// than discarded.
fn remove_context_file(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => crate::logging::warn(&format!(
            "reload recovery context: could not remove consumed file {}: {}",
            path.display(),
            error
        )),
    }
}

impl ReloadContext {
    fn sanitize_session_id(session_id: &str) -> String {
        session_id
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect()
    }

    pub fn path_for_session(session_id: &str) -> Result<PathBuf> {
        let sanitized = Self::sanitize_session_id(session_id);
        Ok(crate::storage::horon_agent_dir()?.join(format!("reload-context-{}.json", sanitized)))
    }

    #[cfg(test)]
    pub fn save(&self) -> Result<()> {
        let path = Self::path_for_session(&self.session_id)?;
        crate::storage::write_json(&path, self)?;
        Ok(())
    }

    /// Peek at context for a specific session without consuming it.
    pub fn peek_for_session(session_id: &str) -> Result<Option<Self>> {
        let session_path = Self::path_for_session(session_id)?;
        if !session_path.exists() {
            return Ok(None);
        }
        Ok(Some(crate::storage::read_json(&session_path)?))
    }

    /// Load context only if it belongs to the given session; consumes on success.
    pub fn load_for_session(session_id: &str) -> Result<Option<Self>> {
        let session_path = Self::path_for_session(session_id)?;
        if !session_path.exists() {
            return Ok(None);
        }
        let ctx: Self = crate::storage::read_json(&session_path)?;
        remove_context_file(&session_path);
        Ok(Some(ctx))
    }

    fn task_info_suffix(&self) -> String {
        match &self.task_context {
            Some(task) => format!("\nTask context: {}", task),
            None => String::new(),
        }
    }

    pub fn reconnect_notice_line(&self) -> String {
        format!("Reloaded with build {}", self.version_after)
    }

    pub fn continuation_message(&self, background_task_note: &str, restored_turns: Option<usize>) -> String {
        let task_info = self.task_info_suffix();
        let turns_note = match restored_turns {
            Some(turns) => format!(" Session restored with {} turns.", turns),
            None => String::new(),
        };
        format!(
            "Reload succeeded ({} → {}).{}{}{} Continue immediately from where you left off. Do not ask the user what to do next. Do not summarize the reload.",
            self.version_before, self.version_after, task_info, background_task_note, turns_note
        )
    }

    pub fn interrupted_session_continuation_message() -> String {
        "Your session was interrupted by a server reload while a tool was running. The tool was aborted and results may be incomplete. Continue exactly where you left off and do not ask the user what to do next.".to_string()
    }

    pub fn recovery_directive(
        reload_ctx: Option<&Self>,
        was_interrupted: bool,
        background_task_note: &str,
        restored_turns: Option<usize>,
    ) -> Option<ReloadRecoveryDirective> {
        if let Some(ctx) = reload_ctx {
            return Some(ReloadRecoveryDirective {
                reconnect_notice: Some(ctx.reconnect_notice_line()),
                continuation_message: ctx.continuation_message(background_task_note, restored_turns),
            });
        }

        if was_interrupted {
            return Some(ReloadRecoveryDirective {
                reconnect_notice: None,
                continuation_message: Self::interrupted_session_continuation_message(),
            });
        }

        None
    }

    pub fn recovery_directive_for_session(
        session_id: &str,
        reload_ctx: Option<&Self>,
        was_interrupted: bool,
        restored_turns: Option<usize>,
    ) -> Option<ReloadRecoveryDirective> {
        Self::recovery_directive(
            reload_ctx,
            was_interrupted,
            &persisted_background_tasks_note(session_id),
            restored_turns,
        )
    }

    pub fn log_recovery_outcome(flow: &str, session_id: &str, outcome: &str, detail: &str) {
        crate::logging::info(&format!(
            "reload recovery flow={} session_id={} outcome={} detail={}",
            flow, session_id, outcome, detail
        ));
    }
}

pub fn persisted_background_tasks_note(session_id: &str) -> String {
    let mut notes = String::new();

    let tasks = crate::background::global().persisted_detached_running_tasks_for_session(session_id);
    if !tasks.is_empty() {
        let task_list = tasks
            .iter()
            .map(|task| format!("{} ({})", task.task_id, task.tool_name))
            .collect::<Vec<_>>()
            .join(", ");

        notes.push_str(&format!(
            "\nPersisted background task(s) for this session are still running: {}. Do not rerun those commands. Check them first with the `wait` tool (`wait action=\"list\"`, `wait action=\"status\" task_id=...`, or `wait action=\"output\" task_id=...`).",
            task_list
        ));
    }

    // Background awaits auto-resume on the new server and report via
    // notify/wake, so they need no agent action. Only blocking awaits, whose
    // socket waiter dies with the old process, must be rerun by the agent.
    let pending_awaits: Vec<_> = crate::server::pending_await_members_for_session(session_id)
        .into_iter()
        .filter(|state| !state.background)
        .collect();
    if !pending_awaits.is_empty() {
        let await_list = pending_awaits
            .iter()
            .map(|state| {
                let watch = if state.requested_ids.is_empty() {
                    "entire swarm".to_string()
                } else {
                    state.requested_ids.join(", ")
                };
                let remaining_secs = state.remaining_timeout().as_secs();
                format!(
                    "{} -> [{}], {}s remaining",
                    watch,
                    state.target_status.join(", "),
                    remaining_secs
                )
            })
            .collect::<Vec<_>>()
            .join("; ");

        notes.push_str(&format!(
            "\nPersisted blocking `swarm await_members` wait(s) are still pending: {}. If you still need those coordination points after reload, rerun the same `swarm` call with action `await_members` to resume them with the remaining timeout instead of starting over. (Background awaits resume automatically and will notify you.)",
            await_list
        ));
    }

    notes
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReloadRecoveryRole {
    Initiator,
    InterruptedPeer,
    Headless,
}

impl ReloadRecoveryRole {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Initiator => "initiator",
            Self::InterruptedPeer => "interrupted_peer",
            Self::Headless => "headless",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReloadRecoveryStatus {
    Pending,
    Delivered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ReloadRecoveryRecord {
    pub reload_id: String,
    pub session_id: String,
    pub role: ReloadRecoveryRole,
    pub status: ReloadRecoveryStatus,
    pub directive: ReloadRecoveryDirective,
    pub reason: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct GarbageCollectionStats {
    pub removed: usize,
    pub retained: usize,
    pub errors: usize,
}

fn sanitize_session_id(session_id: &str) -> String {
    session_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn recovery_dir() -> Result<PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join("reload-recovery"))
}

pub(super) fn path_for_session(session_id: &str) -> Result<PathBuf> {
    Ok(recovery_dir()?.join(format!("{}.json", sanitize_session_id(session_id))))
}

fn stopped_path(session_id: &str) -> Result<PathBuf> {
    Ok(crate::storage::horon_agent_dir()?
        .join("stopped-turns")
        .join(format!("{}.json", sanitize_session_id(session_id))))
}

/// Remember that a user stopped the turn of `session_id`.
///
/// Its transcript ends like one that a crash or a reload cut off, with a prompt
/// or a tool result that nobody answered, and would be continued after the next
/// start of the server.
pub(super) fn note_stopped(session_id: &str) {
    let written = stopped_path(session_id).and_then(|path| crate::storage::write_json(&path, &Timestamp::now()));
    if let Err(error) = written {
        crate::logging::warn(&format!(
            "could not note that session {session_id} was stopped: {error}"
        ));
    }
}

/// Whether a user stopped `session_id` after its last message.
pub(super) fn was_stopped(session_id: &str, last_message: Option<Timestamp>) -> bool {
    stopped_path(session_id)
        .and_then(|path| crate::storage::read_json::<Timestamp>(&path))
        .is_ok_and(|stopped| last_message.is_some_and(|last| last <= stopped))
}

fn remove_record_files(path: &std::path::Path) -> Result<()> {
    for candidate in [path.to_path_buf(), path.with_extension("bak")] {
        match std::fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }

    if let Some(parent) = path.parent() {
        // Best effort: a platform with no directory sync reports success.
        let _ = horon_agent_platform::sync_dir(parent, horon_agent_platform::SyncMode::Full);
    }
    Ok(())
}

fn pending_record_is_expired(record: &ReloadRecoveryRecord, now: SystemTime) -> Option<bool> {
    let Ok(created_at) = Timestamp::parse_rfc3339(&record.created_at) else {
        // A stamp nobody can read cannot be judged, which is what the previous
        // parse failure reported.
        return None;
    };
    // A record stamped in the future is not expired, which is what the
    // `duration_since` failure meant before.
    Some(Timestamp::from(now) - created_at >= TimeDelta::seconds(PENDING_RECORD_MAX_AGE_SECS))
}

fn file_is_expired(path: &std::path::Path, now: SystemTime) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .map(|age| age >= PENDING_RECORD_MAX_AGE)
        .unwrap_or(false)
}

/// Removes consumed records and pending/corrupt records too old to be useful.
///
/// This is run synchronously before the server starts accepting clients, so it
/// cannot race in-process recovery writes. A record path is unique per session,
/// which also bounds repeated reloads for active sessions between sweeps.
pub(super) fn collect_garbage() -> Result<GarbageCollectionStats> {
    collect_garbage_at(SystemTime::now())
}

fn collect_garbage_at(now: SystemTime) -> Result<GarbageCollectionStats> {
    let dir = recovery_dir()?;
    if !dir.exists() {
        return Ok(GarbageCollectionStats::default());
    }

    let mut stats = GarbageCollectionStats::default();
    for entry in std::fs::read_dir(&dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                stats.errors += 1;
                continue;
            }
        };
        let path = entry.path();
        let extension = path.extension().and_then(|extension| extension.to_str());
        if extension == Some("bak") {
            let primary = path.with_extension("json");
            if !primary.exists() && file_is_expired(&path, now) {
                match std::fs::remove_file(&path) {
                    Ok(()) => stats.removed += 1,
                    Err(error) => {
                        stats.errors += 1;
                        crate::logging::warn(&format!(
                            "reload recovery store: failed to collect orphan backup {}: {}",
                            path.display(),
                            error
                        ));
                    }
                }
            }
            continue;
        }
        if extension != Some("json") {
            continue;
        }

        let should_remove = match crate::storage::read_json::<ReloadRecoveryRecord>(&path) {
            Ok(record) => {
                record.status == ReloadRecoveryStatus::Delivered
                    || pending_record_is_expired(&record, now).unwrap_or_else(|| file_is_expired(&path, now))
            }
            Err(_) => file_is_expired(&path, now),
        };
        if !should_remove {
            stats.retained += 1;
            continue;
        }

        match remove_record_files(&path) {
            Ok(()) => stats.removed += 1,
            Err(error) => {
                stats.errors += 1;
                crate::logging::warn(&format!(
                    "reload recovery store: failed to collect {}: {}",
                    path.display(),
                    error
                ));
            }
        }
    }
    Ok(stats)
}

pub(super) fn persist_intent(
    reload_id: &str,
    session_id: &str,
    role: ReloadRecoveryRole,
    directive: ReloadRecoveryDirective,
    reason: impl Into<String>,
) -> Result<()> {
    let role_label = role.as_str();
    let record = ReloadRecoveryRecord {
        reload_id: reload_id.to_string(),
        session_id: session_id.to_string(),
        role,
        status: ReloadRecoveryStatus::Pending,
        directive,
        reason: reason.into(),
        created_at: Timestamp::now().to_rfc3339(),
        delivered_at: None,
    };
    let path = path_for_session(session_id)?;
    crate::storage::write_json(&path, &record)?;
    crate::logging::info(&format!(
        "reload recovery store: persisted intent reload_id={} session={} role={} path={}",
        reload_id,
        session_id,
        role_label,
        path.display()
    ));
    Ok(())
}

pub(super) fn peek_for_session(session_id: &str) -> Result<Option<ReloadRecoveryRecord>> {
    let path = path_for_session(session_id)?;
    if !path.exists() {
        return Ok(None);
    }
    crate::storage::read_json(&path).map(Some)
}

#[cfg(test)]
pub(super) fn has_pending_for_session(session_id: &str) -> bool {
    peek_for_session(session_id)
        .ok()
        .flatten()
        .map(|record| record.status == ReloadRecoveryStatus::Pending)
        .unwrap_or(false)
}

/// Return the pending recovery directive for inclusion in a bootstrap/history
/// payload without consuming it.
///
/// A History frame can be lost if the client disconnects or re-execs after the
/// server writes the payload but before the TUI queues/sends the hidden
/// continuation. Therefore History generation must not mark the durable intent
/// delivered. Delivery is recorded only when the replacement server accepts the
/// matching continuation message.
pub(super) fn pending_directive_for_session(session_id: &str) -> Result<Option<ReloadRecoveryDirective>> {
    let path = path_for_session(session_id)?;
    if !path.exists() {
        return Ok(None);
    }

    let record: ReloadRecoveryRecord = crate::storage::read_json(&path)?;
    if record.status != ReloadRecoveryStatus::Pending {
        super::reload_trace::record_value(
            &record.reload_id,
            "intent_peek_skipped",
            serde_json::json!({
                "session_id": session_id,
                "status": format!("{:?}", record.status),
            }),
        );
        crate::logging::info(&format!(
            "reload recovery store: skipping non-pending intent session={} reload_id={} status={:?}",
            session_id, record.reload_id, record.status
        ));
        return Ok(None);
    }

    let directive = record.directive.clone();
    super::reload_trace::record_value(
        &record.reload_id,
        "intent_attached_to_history",
        serde_json::json!({
            "session_id": session_id,
            "role": record.role.as_str(),
            "path": path,
        }),
    );
    crate::logging::info(&format!(
        "reload recovery store: attached pending intent reload_id={} session={} role={} without marking delivered",
        record.reload_id,
        session_id,
        record.role.as_str()
    ));
    Ok(Some(directive))
}

/// The continuation each session accepted last, and when.
static CONTINUED: LazyLock<Mutex<HashMap<String, (String, Instant)>>> = LazyLock::new(Mutex::default);

/// How long clients that watched one session take to come back after a reload.
const CLIENTS_RETURN_WITHIN: Duration = Duration::from_secs(120);

/// Whether a message with `reminder` starts a turn in `session_id`: false for a
/// continuation that another client already sent after the same reload.
///
/// Records the intent as delivered when the message answers it.
pub(super) fn accepts_continuation(session_id: &str, reminder: &str) -> bool {
    let delivered = mark_delivered_if_matching_continuation(session_id, reminder, "client_message_accepted")
        .unwrap_or_else(|error| {
            crate::logging::warn(&format!(
                "Failed to mark reload recovery intent delivered for session={session_id}: {error}"
            ));
            false
        });
    let mut continued = CONTINUED.lock().unwrap_or_else(PoisonError::into_inner);
    continued.retain(|_, (_, at)| at.elapsed() < CLIENTS_RETURN_WITHIN);
    if !delivered && continued.get(session_id).is_some_and(|(sent, _)| sent == reminder) {
        return false;
    }
    if delivered || reminder == ReloadContext::interrupted_session_continuation_message() {
        continued.insert(session_id.to_string(), (reminder.to_string(), Instant::now()));
    }
    true
}

pub(super) fn mark_delivered_if_matching_continuation(
    session_id: &str,
    continuation_message: &str,
    accepted_by: &str,
) -> Result<bool> {
    let path = path_for_session(session_id)?;
    if !path.exists() {
        return Ok(false);
    }

    let mut record: ReloadRecoveryRecord = crate::storage::read_json(&path)?;
    if record.status != ReloadRecoveryStatus::Pending {
        super::reload_trace::record_value(
            &record.reload_id,
            "intent_delivery_skipped",
            serde_json::json!({
                "session_id": session_id,
                "status": format!("{:?}", record.status),
                "accepted_by": accepted_by,
            }),
        );
        return Ok(false);
    }

    if record.directive.continuation_message != continuation_message {
        super::reload_trace::record_value(
            &record.reload_id,
            "intent_delivery_mismatch",
            serde_json::json!({
                "session_id": session_id,
                "accepted_by": accepted_by,
                "expected_chars": record.directive.continuation_message.len(),
                "received_chars": continuation_message.len(),
            }),
        );
        crate::logging::warn(&format!(
            "reload recovery store: continuation mismatch session={} reload_id={} accepted_by={} expected_chars={} received_chars={}",
            session_id,
            record.reload_id,
            accepted_by,
            record.directive.continuation_message.len(),
            continuation_message.len()
        ));
        return Ok(false);
    }

    record.status = ReloadRecoveryStatus::Delivered;
    record.delivered_at = Some(Timestamp::now().to_rfc3339());
    crate::storage::write_json(&path, &record)?;
    super::reload_trace::record_value(
        &record.reload_id,
        "intent_delivered",
        serde_json::json!({
            "session_id": session_id,
            "role": record.role.as_str(),
            "accepted_by": accepted_by,
            "path": path,
        }),
    );
    crate::logging::info(&format!(
        "reload recovery store: delivered intent reload_id={} session={} role={} accepted_by={}",
        record.reload_id,
        session_id,
        record.role.as_str(),
        accepted_by
    ));
    if let Err(error) = remove_record_files(&path) {
        // Delivery is already durable. Leave the consumed record for the next
        // startup sweep rather than reporting the accepted continuation as a
        // failure and risking duplicate recovery work.
        crate::logging::warn(&format!(
            "reload recovery store: could not remove delivered intent session={} path={}: {}",
            session_id,
            path.display(),
            error
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct IsolatedHome {
        prev_home: Option<std::ffi::OsString>,
        _temp: tempfile::TempDir,
    }

    impl IsolatedHome {
        fn new() -> Self {
            let temp = tempfile::TempDir::new().expect("horon-agent home");
            let prev_home = std::env::var_os("HORON_HOME");
            crate::env::set_var("HORON_HOME", temp.path());
            Self { prev_home, _temp: temp }
        }
    }

    impl Drop for IsolatedHome {
        fn drop(&mut self) {
            if let Some(prev) = self.prev_home.take() {
                crate::env::set_var("HORON_HOME", prev);
            } else {
                crate::env::remove_var("HORON_HOME");
            }
        }
    }

    fn directive(message: &str) -> ReloadRecoveryDirective {
        ReloadRecoveryDirective {
            reconnect_notice: Some("reconnected".to_string()),
            continuation_message: message.to_string(),
        }
    }

    #[test]
    fn path_for_session_stays_inside_recovery_dir() -> Result<()> {
        let _lock = crate::storage::lock_test_env();
        let _home = IsolatedHome::new();

        let dir = recovery_dir()?;
        let evil = path_for_session("../../escape")?;
        assert!(
            evil.starts_with(&dir),
            "traversal session id escaped recovery dir: {} not under {}",
            evil.display(),
            dir.display()
        );
        assert_eq!(evil.file_name().and_then(|n| n.to_str()), Some("______escape.json"));
        Ok(())
    }

    #[test]
    fn one_of_the_clients_that_watched_a_session_continues_it() -> Result<()> {
        let _lock = crate::storage::lock_test_env();
        let _home = IsolatedHome::new();
        let intent = |reload: &str| {
            persist_intent(
                reload,
                "session-watched",
                ReloadRecoveryRole::InterruptedPeer,
                directive("go on"),
                "two clients",
            )
        };

        intent("reload-1")?;
        assert!(accepts_continuation("session-watched", "go on"));
        assert!(!accepts_continuation("session-watched", "go on"), "a second client");
        assert!(accepts_continuation("session-other", "go on"));
        assert!(accepts_continuation("session-watched", "another reminder"));

        intent("reload-2")?;
        assert!(accepts_continuation("session-watched", "go on"), "the next reload");
        Ok(())
    }

    #[test]
    fn a_turn_the_user_stopped_is_not_one_that_was_cut_off() {
        let _lock = crate::storage::lock_test_env();
        let _home = IsolatedHome::new();
        let prompt = Timestamp::now();
        assert!(!was_stopped("session-stop", Some(prompt)));

        note_stopped("session-stop");
        assert!(was_stopped("session-stop", Some(prompt)));
        assert!(!was_stopped("session-other", Some(prompt)));

        let next_prompt = Timestamp::now() + TimeDelta::seconds(1);
        assert!(!was_stopped("session-stop", Some(next_prompt)), "a later turn");
    }

    #[test]
    fn mark_delivered_is_idempotent_and_matches_exact_continuation() -> Result<()> {
        let _lock = crate::storage::lock_test_env();
        let _home = IsolatedHome::new();

        let session_id = "session-deliver";
        let continuation = "exact continuation body";
        persist_intent(
            "reload-deliver",
            session_id,
            ReloadRecoveryRole::Initiator,
            directive(continuation),
            "delivery test",
        )?;

        // A non-matching continuation must not consume the intent.
        assert!(!mark_delivered_if_matching_continuation(
            session_id,
            "some other message",
            "server-a",
        )?);
        assert!(
            has_pending_for_session(session_id),
            "mismatched continuation must leave intent pending"
        );

        // The exact continuation consumes it exactly once.
        assert!(mark_delivered_if_matching_continuation(
            session_id,
            continuation,
            "server-a",
        )?);
        assert!(!has_pending_for_session(session_id));

        // Re-delivery is a no-op (idempotent) even with the right body.
        assert!(!mark_delivered_if_matching_continuation(
            session_id,
            continuation,
            "server-b",
        )?);

        // Consumed intents are removed immediately; startup GC covers a crash
        // between the delivered write and this deletion.
        assert!(peek_for_session(session_id)?.is_none());
        assert!(!path_for_session(session_id)?.with_extension("bak").exists());
        Ok(())
    }
}
