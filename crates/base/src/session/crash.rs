use super::{Session, SessionStatus, active_pids_dir, session_exists, store_paths};
use crate::id::extract_session_name;
use crate::message::{ContentBlock, Role};
use crate::storage;
use anyhow::Result;
use horon_agent_time::{Duration, Timestamp};
use std::collections::{HashMap, HashSet};

const RELEVANT_CRASH_GROUP_WINDOW_SECS: i64 = 60;

/// Recover crashed sessions from the most relevant crash group (text-only).
/// Returns new recovery session IDs (most recent first).
pub fn recover_crashed_sessions() -> Result<Vec<String>> {
    recover_crashed_sessions_matching(None)
}

/// Recover the specific crashed sessions chosen by the picker.
///
/// This is intentionally stricter than `recover_crashed_sessions`: the picker has
/// already guessed the relevant crash group, so this avoids restoring stale
/// crashed sessions that happen to still exist on disk.
pub fn recover_crashed_sessions_by_ids(session_ids: &[String]) -> Result<Vec<String>> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let allowed: HashSet<String> = session_ids.iter().cloned().collect();
    recover_crashed_sessions_for_allowed_ids(&allowed)
}

fn recover_crashed_sessions_for_allowed_ids(allowed_ids: &HashSet<String>) -> Result<Vec<String>> {
    let paths = store_paths()?;
    if !paths.root().exists() {
        return Ok(Vec::new());
    }

    let mut recovered_parents: HashSet<String> = HashSet::new();
    for source in horon_agent_session_store::reader::sources(&paths)? {
        let stem = source.session_id.as_str();
        if stem.starts_with("session_recovery_")
            && let Ok(session) = Session::load_startup_stub(stem)
            && let Some(parent) = session.parent_id
        {
            recovered_parents.insert(parent);
        }
    }

    let mut crashed = Vec::with_capacity(allowed_ids.len());
    for session_id in allowed_ids {
        if recovered_parents.contains(session_id) || !session_exists(session_id) {
            continue;
        }
        let mut session = Session::load(session_id)?;
        if session.detect_crash() {
            let _ = session.save();
        }
        if matches!(session.status, SessionStatus::Crashed { .. }) {
            crashed.push(session);
        }
    }

    recover_loaded_crashed_sessions(crashed)
}

fn recover_crashed_sessions_matching(allowed_ids: Option<&HashSet<String>>) -> Result<Vec<String>> {
    let paths = store_paths()?;
    if !paths.root().exists() {
        return Ok(Vec::new());
    }

    let mut sessions: Vec<Session> = Vec::new();
    for source in horon_agent_session_store::reader::sources(&paths)? {
        let stem = source.session_id.as_str();
        if let Ok(mut session) = Session::load(stem) {
            if session.detect_crash() {
                let _ = session.save();
            }
            sessions.push(session);
        }
    }

    // Track existing recovery sessions to avoid duplicates
    let mut recovered_parents: HashSet<String> = HashSet::new();
    for s in &sessions {
        if s.id.starts_with("session_recovery_")
            && let Some(parent) = s.parent_id.as_ref()
        {
            recovered_parents.insert(parent.clone());
        }
    }

    let mut crashed: Vec<Session> = sessions
        .into_iter()
        .filter(|s| matches!(s.status, SessionStatus::Crashed { .. }))
        .filter(|s| !recovered_parents.contains(&s.id))
        .collect();

    if let Some(allowed_ids) = allowed_ids {
        crashed.retain(|s| allowed_ids.contains(&s.id));
    }

    if crashed.is_empty() {
        return Ok(Vec::new());
    }

    if allowed_ids.is_none() {
        retain_relevant_crash_group(&mut crashed);
    }

    recover_loaded_crashed_sessions(crashed)
}

fn recover_loaded_crashed_sessions(mut crashed: Vec<Session>) -> Result<Vec<String>> {
    crashed.sort_by_key(|session| std::cmp::Reverse(crash_timestamp(session)));

    let mut new_ids = Vec::new();
    for old in crashed {
        let new_id = format!("session_recovery_{}", crate::id::new_id("rec"));
        let mut new_session = Session::create_with_id(new_id.clone(), Some(old.id.clone()), old.title.clone());
        new_session.custom_title = old.custom_title.clone();
        new_session.working_dir = old.working_dir.clone();
        new_session.provider_key = old.provider_key.clone();
        new_session.route_api_method = old.route_api_method.clone();
        new_session.model = old.model.clone();
        new_session.improve_mode = old.improve_mode;
        new_session.consult = old.consult;
        new_session.role_tools = old.role_tools.clone();
        new_session.mark_branch();
        new_session.is_debug = old.is_debug;
        new_session.saved = old.saved;
        new_session.save_label = old.save_label.clone();
        new_session.provider_session_id = None;
        new_session.status = SessionStatus::Closed;

        // Add a recovery header
        new_session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: format!("Recovered from crashed session `{}` ({})", old.id, old.display_name()),
                cache_control: None,
            }],
        );

        for msg in old.history_messages()? {
            let kept_blocks: Vec<ContentBlock> = msg
                .content
                .into_iter()
                .filter(|block| matches!(block, ContentBlock::Text { .. }))
                .collect();
            if kept_blocks.is_empty() {
                continue;
            }
            new_session.add_message(msg.role, kept_blocks);
        }

        new_session.save()?;
        new_ids.push(new_id);
    }

    Ok(new_ids)
}

fn crash_timestamp(session: &Session) -> Timestamp {
    session.last_active_at.unwrap_or(session.updated_at)
}

fn retain_relevant_crash_group(crashed: &mut Vec<Session>) -> Option<Timestamp> {
    let most_recent = crashed.iter().map(crash_timestamp).max()?;
    let crash_window = Duration::seconds(RELEVANT_CRASH_GROUP_WINDOW_SECS);
    crashed.retain(|s| {
        let delta = most_recent - crash_timestamp(s);
        delta >= Duration::ZERO && delta <= crash_window
    });
    Some(most_recent)
}

/// Info about crashed sessions pending batch restore
#[derive(Debug, Clone)]
pub struct CrashedSessionsInfo {
    /// Session IDs in the guessed relevant restore group.
    pub session_ids: Vec<String>,
    /// Display names of sessions in the guessed relevant restore group.
    pub display_names: Vec<String>,
    /// When the most recent crash occurred
    pub most_recent_crash: Timestamp,
    /// Crashed sessions excluded because they were outside the relevant group.
    pub omitted_crashed_count: usize,
}

/// Detect crashed sessions that can be batch restored.
/// Returns info about crashed sessions within the crash window (60 seconds),
/// excluding any that have already been recovered.
pub fn detect_crashed_sessions() -> Result<Option<CrashedSessionsInfo>> {
    let paths = store_paths()?;
    if !paths.root().exists() {
        return Ok(None);
    }

    let mut sessions: Vec<Session> = Vec::new();
    for source in horon_agent_session_store::reader::sources(&paths)? {
        let stem = source.session_id.as_str();
        if let Ok(mut session) = Session::load(stem) {
            if session.detect_crash() {
                let _ = session.save();
            }
            sessions.push(session);
        }
    }

    // Track existing recovery sessions to avoid showing already-recovered crashes
    let mut recovered_parents: HashSet<String> = HashSet::new();
    for s in &sessions {
        if s.id.starts_with("session_recovery_")
            && let Some(parent) = s.parent_id.as_ref()
        {
            recovered_parents.insert(parent.clone());
        }
    }

    // Filter to crashed sessions that haven't been recovered
    let mut crashed: Vec<Session> = sessions
        .into_iter()
        .filter(|s| matches!(s.status, SessionStatus::Crashed { .. }))
        .filter(|s| !recovered_parents.contains(&s.id))
        .collect();

    if crashed.is_empty() {
        return Ok(None);
    }

    let total_unrecovered_crashed = crashed.len();
    let most_recent = retain_relevant_crash_group(&mut crashed).unwrap_or_else(Timestamp::now);

    if crashed.is_empty() {
        return Ok(None);
    }

    // Sort by most recent first
    crashed.sort_by_key(|session| std::cmp::Reverse(crash_timestamp(session)));

    let session_ids: Vec<String> = crashed.iter().map(|s| s.id.clone()).collect();
    let display_names: Vec<String> = crashed.iter().map(|s| s.display_name().to_string()).collect();

    Ok(Some(CrashedSessionsInfo {
        session_ids,
        display_names,
        most_recent_crash: most_recent,
        omitted_crashed_count: total_unrecovered_crashed.saturating_sub(crashed.len()),
    }))
}

/// Find recent crashed sessions for showing resume hints.
///
/// Uses a fast O(n) scan of `~/.horon/active_pids/` (typically 0-5 files)
/// instead of scanning the full sessions directory (tens of thousands).
/// Each file in active_pids/ contains a PID; if that PID is dead, the
/// session crashed. We then load only those specific session files.
///
/// Falls back to the legacy directory scan if active_pids/ doesn't exist
/// (first run after upgrade).
pub fn find_recent_crashed_sessions() -> Vec<(String, String)> {
    if let Some(results) = find_crashed_via_pid_files() {
        return results;
    }
    find_crashed_legacy_scan()
}

/// Fast path: check active_pids/ directory for dead PIDs.
fn find_crashed_via_pid_files() -> Option<Vec<(String, String)>> {
    let dir = active_pids_dir()?;
    if !dir.exists() {
        return None;
    }

    let entries = std::fs::read_dir(&dir).ok()?;
    let cutoff = Timestamp::now() - Duration::hours(24);
    let mut crashed: Vec<(String, String, Timestamp)> = Vec::new();

    for entry in entries.flatten() {
        let session_id = match entry.file_name().to_str() {
            Some(s) => s.to_string(),
            None => continue,
        };

        let pid_str = match std::fs::read_to_string(entry.path()) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let pid: u32 = match pid_str.trim().parse() {
            Ok(p) => p,
            Err(_) => {
                let _ = std::fs::remove_file(entry.path());
                continue;
            }
        };

        if is_pid_running(pid) {
            continue;
        }

        match Session::load(&session_id) {
            Ok(mut session) => {
                // The binding's activity clock is written when the session is
                // taken over, so a daemon that died mid-turn leaves one older
                // than the work it was doing. The hint is about the work, so the
                // later of the two clocks decides whether this is recent, and it
                // is read before the status change below moves `updated_at`.
                let ts = match session.last_active_at {
                    Some(active) => active.max(session.updated_at),
                    None => session.updated_at,
                };
                // Idle-vs-interrupted disposition (upstream #988, extended to
                // the PID detector): losing the process is only a crash when
                // it interrupts unfinished work. A leftover streaming marker
                // proves the session was mid-turn when its owner died
                // (`StreamingGuard` clears the marker on every exit path —
                // normal return, `?`, interrupt, panic — so only a killed
                // process leaves one behind). No marker = idle = ordinary
                // close, same as the disconnect path's idle rule. This stops
                // daemon restarts stamping every owned idle session Crashed.
                // Fail toward crash when the marker dir is unreadable: crash
                // recovery is fail-noisy, never fail-silent.
                if had_streaming_marker(&session_id) {
                    session.mark_crashed(Some(format!(
                        "Process {} exited unexpectedly (no shutdown signal captured)",
                        pid
                    )));
                } else {
                    session.mark_closed();
                }
                let _ = session.save();
                if ts <= cutoff {
                    continue;
                }
                let name = extract_session_name(&session_id).unwrap_or(&session_id).to_string();
                crashed.push((session_id, name, ts));
            }
            Err(_) => {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    crashed.sort_by(|a, b| b.2.cmp(&a.2));
    Some(crashed.into_iter().map(|(id, name, _)| (id, name)).collect())
}

/// True when a streaming marker file exists for this session — i.e. the
/// session was mid-turn when its owner died. Any content counts (even a
/// stale marker naming the dead owner): `StreamingGuard` removes the file
/// on every orderly exit, so presence alone proves interruption. Missing
/// marker dir or I/O error returns true (fail toward crash recovery, never
/// silently close a session that may hold interrupted work).
fn had_streaming_marker(session_id: &str) -> bool {
    let Some(dir) = storage::streaming_pids_dir() else {
        return true;
    };
    match std::fs::read_dir(&dir) {
        Ok(_) => dir.join(session_id).exists(),
        Err(_) => true,
    }
}

/// One crashed-session candidate: id, short name, updated at, last active at.
type LegacyCandidate = (String, Option<String>, Timestamp, Option<Timestamp>);

/// Legacy fallback: scan the full sessions directory.
///
/// The historical status of an old snapshot is not runtime state, so it is read
/// from the preserved auxiliary through the one legacy module rather than
/// resurrected on a loaded session. A canonical log whose own replay disagrees
/// with its aux history is not a legacy crash.
fn find_crashed_legacy_scan() -> Vec<(String, String)> {
    let paths = match store_paths() {
        Ok(paths) => paths,
        Err(_) => return Vec::new(),
    };
    if !paths.root().exists() {
        return Vec::new();
    }

    let cutoff = Timestamp::now() - Duration::hours(24);
    let cutoff_system = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(24 * 3600))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let home = match paths.root().parent() {
        Some(home) => home.to_path_buf(),
        None => return Vec::new(),
    };

    let mut recovered_parents: HashSet<String> = HashSet::new();
    let mut candidates: Vec<LegacyCandidate> = Vec::new();

    let sources = match horon_agent_session_store::reader::sources(&paths) {
        Ok(sources) => sources,
        Err(_) => return Vec::new(),
    };

    for source in sources {
        if source.modified < cutoff_system || source.size == 0 {
            continue;
        }
        let id = source.session_id;
        let read = match horon_agent_session_store::legacy::LegacySource::new(&home, id.clone())
            .and_then(|source| source.read())
        {
            Ok(read) => read,
            Err(_) => continue,
        };
        let crashed = read
            .auxiliary
            .get("status")
            .is_some_and(|status| status.get("Crashed").is_some())
            || read.auxiliary.get("status").is_some_and(|status| status == "crashed");
        if id.as_str().starts_with("session_recovery_")
            && let Some(parent) = read.metadata.parent_id.as_ref()
        {
            recovered_parents.insert(parent.clone());
        }
        if crashed {
            let last_active_at = read
                .auxiliary
                .get("last_active_at")
                .and_then(|value| serde_json::from_value(value.clone()).ok());
            candidates.push((
                id.as_str().to_owned(),
                read.metadata.short_name,
                read.metadata.updated_at,
                last_active_at,
            ));
        }
    }

    let mut crashed: Vec<_> = candidates
        .into_iter()
        .filter(|(id, _, _, _)| !recovered_parents.contains(id))
        .filter(|(_, _, updated_at, last_active_at)| last_active_at.unwrap_or(*updated_at) > cutoff)
        .collect();

    crashed.sort_by(|a, b| b.2.cmp(&a.2));

    crashed
        .into_iter()
        .map(|(id, short_name, _, _)| {
            let name = short_name
                .or_else(|| extract_session_name(&id).map(ToOwned::to_owned))
                .unwrap_or_else(|| id.clone());
            (id, name)
        })
        .collect()
}

pub(super) fn is_pid_running(pid: u32) -> bool {
    horon_agent_platform::is_process_running(pid)
}

// ---------------------------------------------------------------------------
// Active PID tracking
// ---------------------------------------------------------------------------
// Lightweight files in ~/.horon/active_pids/<session_id> containing the PID.
// Written on mark_active(), removed on mark_closed()/mark_crashed().
// On startup we only need to scan this tiny directory (usually 0-5 files)
// instead of the entire sessions/ directory (tens of thousands of files).

fn normalize_resume_lookup_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Given a *bare* external provider id, return the id of a locally-imported
/// snapshot (`imported_<tool>_<id>`) if one already exists on disk.
///
/// External CLI sessions (OpenCode, Codex, Claude Code) are imported into the
/// horon-agent store under a stable `imported_<tool>_<provider_id>` stem. Resuming the
/// full imported id always works, but a *bare* provider id (e.g. the OpenCode
/// `ses_...` shown in the resume picker / reload handoff) previously only
/// resolved by re-importing from the external tool's own storage. Once the user
/// removed or reinstalled that tool, the re-import failed and resume hard-exited
/// with "No session found matching 'ses_...'" even though the imported snapshot
/// was still sitting in `~/.horon/sessions` (issue #336).
///
/// Pi sessions are intentionally excluded: their imported id is a hash of the
/// session *path*, not the provider id, so there is no bare-id mapping.
fn resolve_imported_snapshot_id(provider_id: &str) -> Option<String> {
    // Don't double-prefix an id that is already an imported stem.
    if provider_id.starts_with("imported_") {
        return None;
    }

    [
        crate::import::imported_opencode_session_id(provider_id),
        crate::import::imported_codex_session_id(provider_id),
        crate::import::imported_claude_code_session_id(provider_id),
        crate::import::imported_cursor_session_id(provider_id),
    ]
    .into_iter()
    .find(|candidate| session_exists(candidate))
}

/// Whether the log itself is damaged, so that the records before the damage can
/// be saved. A log of a newer version or a full disk is not.
fn salvageable(error: &anyhow::Error) -> bool {
    use horon_agent_session_store::{StoreError, StoreErrorCode as Code};
    error.downcast_ref::<StoreError>().is_some_and(|error| {
        matches!(
            error.code,
            Code::InvalidRecord
                | Code::CorruptLog
                | Code::HashConflict
                | Code::MissingDependency
                | Code::PayloadDigestMismatch
        )
    })
}

/// Find a session by ID, memorable name, generated title, or custom rename.
/// If the input doesn't load as a full session ID, scan recent session snapshots
/// and return the newest matching short name/title.
/// Returns the full session ID if found.
pub fn find_session_by_name_or_id(name_or_id: &str) -> Result<String> {
    // Try loading directly first so stable imported IDs like `imported_codex_*`
    // or other explicit session ids can be resumed without going through the
    // short-name matcher.
    match Session::load(name_or_id) {
        Ok(_) => return Ok(name_or_id.to_string()),
        Err(e) => {
            let conflict = e
                .downcast_ref::<horon_agent_session_store::StoreError>()
                .filter(|error| error.code == horon_agent_session_store::StoreErrorCode::ConflictHeads);
            if let Some(conflict) = conflict {
                anyhow::bail!(
                    "Session '{name_or_id}' was continued on two machines. Choose the branch that goes on here with `horon session select {name_or_id} <head>`; `horon session inspect {name_or_id}` shows how each one ends. Heads: {}",
                    conflict.details.conflict_heads.join(", ")
                );
            }
            if session_exists(name_or_id) {
                let of_the_disk = e
                    .downcast_ref::<horon_agent_session_store::StoreError>()
                    .is_some_and(|error| error.code == horon_agent_session_store::StoreErrorCode::Io);
                let guess = if of_the_disk { "" } else { " (possibly corrupt)" };
                let salvage = if salvageable(&e) {
                    format!(
                        "\n\n`horon session recover-to {name_or_id} --output <new folder>` saves the part before the damage and leaves the original as it is."
                    )
                } else {
                    String::new()
                };
                anyhow::bail!("Session '{name_or_id}' exists but failed to load{guess}:\n  {e}{salvage}");
            }
        }
    }

    // A *bare* external provider id (e.g. an OpenCode `ses_...` or a Codex/Claude
    // session id) may already have a locally-imported snapshot stored under an
    // `imported_<tool>_<id>` stem. Resolve to that snapshot before falling back to
    // re-importing from the external tool's storage, which fails outright once the
    // user has removed/reinstalled that tool (issue #336).
    if let Some(imported_id) = resolve_imported_snapshot_id(name_or_id) {
        return Ok(imported_id);
    }

    // A full generated id (`session_<name>_<millis>_<hex>`) can never match a
    // short name or title, so the scan below (which parses every session file
    // on disk) is pure overhead. With thousands of sessions that scan took
    // ~15s and stalled reload handoffs for ids that only exist server-side.
    if crate::id::is_generated_session_id(name_or_id) {
        anyhow::bail!("No session found matching '{}'", name_or_id);
    }

    // Otherwise, take the most recent session with this short name or title.
    let mut found = sessions_called(name_or_id)?;
    let matches = if found.names.is_empty() {
        found.titles.append(&mut found.parts);
        found.titles
    } else {
        found.names
    };
    match matches.into_iter().max_by_key(|session| session.updated_at) {
        Some(newest) => Ok(newest.id),
        None => anyhow::bail!("No session found matching '{name_or_id}'"),
    }
}

/// Find the one session with this ID, memorable name or whole title, for a
/// command that changes or deletes it. `None` when there is none. Several are an
/// error that lists them, and so is a text that is only part of a title: the
/// newest of them may not be the one that was meant.
pub fn find_one_session(name_or_id: &str) -> Result<Option<String>> {
    find_one_session_mode(name_or_id, false)
}

/// Read-only counterpart of [`find_one_session`] that never locks or repairs
/// caches, so diagnostic and inspection commands leave the store untouched.
pub fn find_one_session_readonly(name_or_id: &str) -> Result<Option<String>> {
    find_one_session_mode(name_or_id, true)
}

fn find_one_session_mode(name_or_id: &str, read_only: bool) -> Result<Option<String>> {
    if session_exists(name_or_id) {
        return Ok(Some(name_or_id.to_string()));
    }
    if crate::id::is_generated_session_id(name_or_id) {
        return Ok(None);
    }
    let SessionsCalled { names, titles, parts } = sessions_called_mode(name_or_id, read_only)?;
    let mut called = if names.is_empty() { titles } else { names };
    if let [only] = called.as_slice() {
        return Ok(Some(only.id.clone()));
    }
    let problem = if called.is_empty() {
        called = parts;
        "is only part of a title. Use the whole title or the ID"
    } else {
        "names more than one session. Use the ID"
    };
    if called.is_empty() {
        return Ok(None);
    }
    const SHOWN: usize = 10;
    called.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
    let list = called
        .iter()
        .take(SHOWN)
        .map(|session| format!("\n  {}  {}", session.id, session.title));
    let more = called.len().saturating_sub(SHOWN);
    let more = if more > 0 {
        format!("\n  and {more} more")
    } else {
        String::new()
    };
    let list = list.collect::<String>();
    anyhow::bail!("'{name_or_id}' {problem}:{list}{more}")
}

/// [`find_one_session`], with an error when there is none.
pub fn require_one_session(name_or_id: &str) -> Result<String> {
    match find_one_session(name_or_id)? {
        Some(id) => Ok(id),
        None => anyhow::bail!("No session found matching '{name_or_id}'"),
    }
}

/// Read-only [`require_one_session`] for commands that must not mutate the store.
pub fn require_one_session_readonly(name_or_id: &str) -> Result<String> {
    match find_one_session_readonly(name_or_id)? {
        Some(id) => Ok(id),
        None => anyhow::bail!("No session found matching '{name_or_id}'"),
    }
}

struct CalledSession {
    id: String,
    title: String,
    updated_at: Timestamp,
}

/// Stored sessions a text can stand for.
#[derive(Default)]
struct SessionsCalled {
    /// Those with this memorable name.
    names: Vec<CalledSession>,
    /// Those with exactly this title.
    titles: Vec<CalledSession>,
    /// Those whose title contains it.
    parts: Vec<CalledSession>,
}

/// [`Session::display_title`] of a catalog row.
fn catalog_title(row: &horon_agent_session_store::catalog::Summary) -> &str {
    let label = row.save_label.as_deref().filter(|_| row.saved);
    [row.custom_title.as_deref(), label, row.title.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|title| !title.is_empty())
        .unwrap_or("")
}

fn metadata_display_title(meta: &horon_agent_session_store::SessionMetadata) -> String {
    let label = meta.save_label.as_deref().filter(|_| meta.saved);
    [meta.custom_title.as_deref(), label, meta.title.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|title| !title.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Read session short name, title, and updated timestamp directly from on-disk
/// originals without locking or repairing any derived cache files.
fn read_session_call_meta_readonly(
    paths: &horon_agent_session_store::SessionPaths,
    source: &horon_agent_session_store::reader::SessionSource,
) -> Option<(Option<String>, String, Timestamp)> {
    use horon_agent_session_store::{KnownEventKind, SessionMetadata, reader::SourceLayout};
    match source.layout {
        SourceLayout::Canonical => {
            let Ok(scan) = horon_agent_session_store::full_scan(paths, &source.session_id) else {
                return None;
            };
            let selected_head = super::event_store::selected(paths, &source.session_id);
            let head = if let Ok(Some(head)) = &selected_head {
                Some(head)
            } else {
                None
            };
            if let Ok(graph) = super::event_store::graph_from_scan(paths, &source.session_id, &scan)
                && let Ok(projection) = graph.replay(head)
            {
                let meta = projection.metadata();
                return Some((meta.short_name.clone(), metadata_display_title(meta), meta.updated_at));
            }
            for event in scan.events.iter().rev() {
                if !matches!(
                    event.kind.known(),
                    Some(KnownEventKind::MetadataChanged | KnownEventKind::SessionCreated)
                ) {
                    continue;
                }
                let raw_meta = match &event.payload {
                    Some(payload) => payload.get("metadata").cloned(),
                    None => event.payload_ref.as_ref().and_then(|reference| {
                        let Ok(path) = paths.blob_file(&source.session_id, &reference.sha256) else {
                            return None;
                        };
                        let Ok(bytes) = std::fs::read(path) else {
                            return None;
                        };
                        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                            return None;
                        };
                        value.get("metadata").cloned()
                    }),
                };
                if let Some(raw_meta) = raw_meta
                    && let Ok(meta) = serde_json::from_value::<SessionMetadata>(raw_meta)
                {
                    return Some((meta.short_name.clone(), metadata_display_title(&meta), meta.updated_at));
                }
            }
            None
        }
        _ => {
            let Ok(raw) = std::fs::read(&source.snapshot) else {
                return None;
            };
            #[derive(serde::Deserialize)]
            struct SnapshotMeta {
                #[serde(default)]
                short_name: Option<String>,
                #[serde(default)]
                custom_title: Option<String>,
                #[serde(default)]
                title: Option<String>,
                #[serde(default)]
                save_label: Option<String>,
                #[serde(default)]
                saved: bool,
                #[serde(default)]
                updated_at: Option<Timestamp>,
            }
            let Ok(meta) = serde_json::from_slice::<SnapshotMeta>(&raw) else {
                return None;
            };
            let label = meta.save_label.as_deref().filter(|_| meta.saved);
            let title = [meta.custom_title.as_deref(), label, meta.title.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
                .find(|title| !title.is_empty())
                .unwrap_or("")
                .to_string();
            let updated_at = meta.updated_at.unwrap_or_else(|| Timestamp::from(source.modified));
            Some((meta.short_name, title, updated_at))
        }
    }
}

fn sessions_called(name: &str) -> Result<SessionsCalled> {
    sessions_called_mode(name, false)
}

fn sessions_called_mode(name: &str, read_only: bool) -> Result<SessionsCalled> {
    let mut found = SessionsCalled::default();
    let paths = store_paths()?;
    if !paths.root().exists() {
        return Ok(found);
    }
    let query = normalize_resume_lookup_text(name);
    // The catalog holds what is asked for here in one file, while opening each
    // session took seconds with a few thousand of them. Read-only callers only
    // read an already-published catalog without locking or repairing caches.
    let mut listed: HashMap<_, _> = if read_only {
        horon_agent_session_store::catalog::cached_rows_readonly(&paths)
            .into_iter()
            .collect()
    } else {
        match horon_agent_session_store::catalog::list_with_skipped(&paths, <_>::default()) {
            Ok(listing) => listing
                .rows
                .into_iter()
                .map(|row| (row.session_id.clone(), row))
                .collect(),
            Err(error) => {
                crate::logging::warn(&format!("Session catalog not read, opening every session: {error}"));
                HashMap::new()
            }
        }
    };
    for source in horon_agent_session_store::reader::sources(&paths)? {
        let stem = source.session_id.as_str();
        let from_id = extract_session_name(stem);
        // An imported session has a name its id does not show.
        let row = listed.remove(&source.session_id).filter(|_| from_id.is_some());
        let loaded = if let Some(row) = row {
            Some((None, catalog_title(&row).to_string(), row.updated_at))
        } else if read_only {
            read_session_call_meta_readonly(&paths, &source)
        } else if let Ok(session) = Session::load_startup_stub(stem).or_else(|_| Session::load(stem)) {
            let title = session.display_title().unwrap_or("").to_string();
            Some((session.short_name, title, session.updated_at))
        } else {
            None
        };
        let (short_name, display_title, updated_at) = match loaded {
            Some(meta) => meta,
            // A damaged, torn-tail, or unreadable session whose ID carries this
            // short name must stay addressable and participate in ambiguity checks.
            None if from_id == Some(name) => (None, String::new(), Timestamp::from(source.modified)),
            None => continue,
        };
        let title = normalize_resume_lookup_text(&display_title);
        let list = if from_id == Some(name) || short_name.as_deref() == Some(name) {
            &mut found.names
        } else if query.is_empty() || !title.contains(&query) {
            continue;
        } else if title == query {
            &mut found.titles
        } else {
            &mut found.parts
        };
        list.push(CalledSession {
            id: stem.to_string(),
            title: display_title,
            updated_at,
        });
    }
    Ok(found)
}

#[cfg(test)]
mod batch_crash_tests {
    use super::*;

    fn isolated_home() -> (tempfile::TempDir, std::sync::MutexGuard<'static, ()>) {
        let guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().expect("tempdir");
        crate::storage::create_store_dir(&temp.path().join("sessions"), true).expect("sessions dir");
        crate::env::set_var("HORON_HOME", temp.path());
        (temp, guard)
    }

    #[test]
    fn a_command_that_changes_a_session_needs_its_whole_name() {
        let (_temp, _guard) = isolated_home();
        let store = |id: &str, title: &str| {
            let mut session = Session::create_with_id(id.to_string(), None, Some(title.to_string()));
            session.save().expect("save session");
        };
        store("session_fox_1770000001000", "My contest results");
        store("session_fox_1770000002000", "Latest news");
        store("session_owl_1770000003000", "Latest news");

        let owl = Some("session_owl_1770000003000".to_string());
        assert_eq!(find_one_session("owl").unwrap(), owl);
        assert_eq!(find_one_session("session_owl_1770000003000").unwrap(), owl);
        let first = Some("session_fox_1770000001000".to_string());
        assert_eq!(find_one_session("my CONTEST results").unwrap(), first);
        assert_eq!(find_one_session("nothing like it").unwrap(), None);
        for (text, listed) in [("fox", 2), ("latest news", 2), ("test", 3)] {
            let refused = find_one_session(text).unwrap_err().to_string();
            assert_eq!(refused.matches("\n  session_").count(), listed, "{refused}");
        }
        // Opening one may still guess.
        assert!(find_session_by_name_or_id("contest").is_ok());
    }

    #[test]
    fn crash_scan_reads_both_layouts_and_a_corrupt_session_cannot_hide_another() {
        let (temp, _guard) = isolated_home();

        let mut canonical = Session::create_with_id(
            "session_healthy_1770000001000".to_string(),
            None,
            Some("Healthy plan".to_string()),
        );
        canonical.status = SessionStatus::Closed;
        canonical.save().expect("save canonical session");

        let legacy_id = "session_legacytitle_1770000002000";
        let mut legacy = Session::create_with_id(legacy_id.to_string(), None, None);
        legacy.mark_closed();
        legacy.last_pid = None;
        legacy.rename_title(Some("Legacy plan".to_string()));
        let legacy_path = super::super::session_path(legacy_id).expect("legacy path");
        storage::write_json(&legacy_path, &legacy).expect("legacy fixture");

        let corrupt_id = "session_corrupt_1770000003000";
        let corrupt_dir = temp.path().join("sessions").join(corrupt_id);
        crate::storage::create_store_dir(&corrupt_dir, false).expect("corrupt session dir");
        let corrupt_bytes: &[u8] = b"{not a record}\n";
        std::fs::write(corrupt_dir.join("events.jsonl"), corrupt_bytes).expect("corrupt log");

        let pid_dir = storage::active_pids_dir().expect("active pid dir");
        crate::storage::create_store_dir(&pid_dir, true).expect("active pid dir created");
        std::fs::write(pid_dir.join(corrupt_id), "999999").expect("stale pid for corrupt");
        std::fs::write(pid_dir.join("session_absent_1770000004000"), "999998").expect("stale pid for absent");

        let crashed = find_recent_crashed_sessions();
        let listed: Vec<&str> = crashed.iter().map(|(id, _)| id.as_str()).collect();
        assert!(
            !listed.contains(&corrupt_id),
            "an unreadable session must not be reported as recovered: {listed:?}"
        );
        assert!(
            !pid_dir.join(corrupt_id).exists(),
            "the dead pid file for an unreadable session is cleared"
        );

        assert_eq!(
            find_session_by_name_or_id("healthy").expect("canonical session by name"),
            "session_healthy_1770000001000",
            "a corrupt neighbour must not remove a healthy canonical session"
        );
        assert_eq!(
            find_session_by_name_or_id("legacytitle").expect("legacy session by title"),
            legacy_id,
            "a corrupt neighbour must not remove a preserved legacy session"
        );
        assert_eq!(
            std::fs::read(corrupt_dir.join("events.jsonl")).expect("corrupt bytes"),
            corrupt_bytes,
            "raw fallback must not rewrite an unreadable original"
        );

        crate::env::remove_var("HORON_HOME");
    }
}
