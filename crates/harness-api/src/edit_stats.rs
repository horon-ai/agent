//! Per-session edit accounting. Never consults the shared worktree or git.
use crate::SessionInfo;
use horon_agent_session_store as store;
use horon_agent_session_store::reader::SourceLayout;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// Cumulative changed lines, not the net diff. A replacement adds and removes
/// a line. Covers built-in write/edit/multiedit/patch/apply_patch only, not shell,
/// MCP or external changes. Repeated edits count again. Forks do not inherit
/// exact counters. Legacy transcript estimates may be incomplete or truncated.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionEditStats {
    pub added: u64,
    pub removed: u64,
    #[serde(default)]
    pub approximate: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn store_paths(dir: &Path) -> store::SessionPaths {
    store::SessionPaths::new(dir.to_path_buf())
}

/// Cumulative edit counts estimated from one session's original history.
///
/// Discovery and both layouts belong to the store reader: a canonical log is
/// replayed through the event store, and a preserved legacy snapshot is read by
/// the one migration module that also serves replay and migration. An estimate
/// that cannot be attributed to this session stays unknown rather than zero.
#[doc(hidden)]
pub fn estimate_session_edit_stats(dir: &Path, id: &str) -> Option<SessionEditStats> {
    let session_id = store::SessionId::parse(id).ok()?;
    let paths = store_paths(dir);
    let source = store::reader::open(&paths, &session_id).ok()??;
    match source.layout {
        SourceLayout::Canonical => canonical_stats(&paths, &session_id),
        SourceLayout::Legacy => legacy_stats(dir, id),
    }
}

fn canonical_stats(paths: &store::SessionPaths, id: &store::SessionId) -> Option<SessionEditStats> {
    let graph = store::EventGraph::open(paths, id).ok()?;
    let view = graph.replay(None).ok()?;
    // Forked transcripts contain their parent's history, which cannot be
    // attributed to this session. Unknown is better than a misleading total.
    if view.metadata().parent_id.is_some() {
        return None;
    }
    let messages = view
        .messages()
        .iter()
        .filter_map(|projected| serde_json::to_value(&projected.message).ok())
        .collect::<Vec<_>>();
    let mut stats = count_legacy_messages(&messages);
    stats.approximate |= view.compaction().is_some();
    Some(stats)
}

fn sessions_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HORON_HOME")
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".horon"))
        })?;
    Some(home.join("sessions"))
}

/// Whether this session already has a counter of its own.
#[doc(hidden)]
pub fn has_session_edit_stats(dir: &Path, id: &str) -> bool {
    dir.join("edit-stats").join(format!("{id}.json")).exists()
}

/// Capture the pre-edit baseline for a session that does not yet have a
/// sidecar counter, without creating files or flushing to disk.
#[doc(hidden)]
pub fn capture_session_edit_baseline(dir: &Path, id: &str) -> SessionEditStats {
    if !valid_id(id) || stamp(dir, id).is_none() {
        return SessionEditStats::default();
    }
    estimate_session_edit_stats(dir, id).unwrap_or(SessionEditStats {
        approximate: true,
        ..Default::default()
    })
}

/// Persist a successful mutation immediately, before tool output truncation or
/// transcript compaction. Caller supplies counts from complete before/after
/// content. This does not make file mutation and accounting crash-atomic.
/// The small counter is locked across threads/processes and atomically replaced.
#[doc(hidden)]
pub fn record_session_edit(dir: &Path, id: &str, delta: SessionEditStats) -> std::io::Result<()> {
    record_session_edit_with_baseline(dir, id, None, delta)
}

/// Variant of [`record_session_edit`] that uses a pre-captured `baseline` when
/// creating the sidecar for the first time, so callers can capture the prior
/// transcript estimate synchronously and defer the disk write and flush.
#[doc(hidden)]
pub fn record_session_edit_with_baseline(
    dir: &Path,
    id: &str,
    baseline: Option<SessionEditStats>,
    delta: SessionEditStats,
) -> std::io::Result<()> {
    if !valid_id(id) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let counter_dir = dir.join("edit-stats");
    horon_agent_platform::create_private_dir(&counter_dir, true)?;
    let mut lock_options = std::fs::OpenOptions::new();
    lock_options.create(true).truncate(false).write(true);
    horon_agent_platform::fs::request_owner_only_mode(&mut lock_options);
    let lock = lock_options.open(counter_dir.join(format!("{id}.lock")))?;
    horon_agent_platform::fs::set_permissions_owner_only_file(&lock)?;
    lock.lock()?;
    let path = counter_dir.join(format!("{id}.json"));
    let mut counted = None;
    match std::fs::read(&path) {
        // A counter that a crash or a full disk left unreadable is counted anew
        // from the transcript, like one that was never written.
        Ok(bytes) => {
            if let Ok(stats) = serde_json::from_slice::<SessionEditStats>(&bytes) {
                counted = Some(stats);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut stats = if let Some(stats) = counted {
        stats
    } else if let Some(base) = baseline {
        base
    } else if stamp(dir, id).is_none() {
        SessionEditStats::default()
    } else {
        estimate_session_edit_stats(dir, id).unwrap_or(SessionEditStats {
            approximate: true,
            ..Default::default()
        })
    };
    stats.added = stats.added.saturating_add(delta.added);
    stats.removed = stats.removed.saturating_add(delta.removed);
    stats.approximate |= delta.approximate;
    let tmp = path.with_extension("json.tmp");
    let mut tmp_options = std::fs::OpenOptions::new();
    tmp_options.write(true).create(true).truncate(true);
    horon_agent_platform::fs::request_owner_only_mode(&mut tmp_options);
    let mut file = tmp_options.open(&tmp)?;
    horon_agent_platform::fs::set_permissions_owner_only_file(&file)?;
    file.write_all(&serde_json::to_vec(&stats)?)?;
    // Keeps a rename from outliving its content. The strongest flush is for
    // originals; this counter can be estimated from one.
    horon_agent_platform::sync_file(&file, horon_agent_platform::SyncMode::Fast)?;
    drop(file);
    std::fs::rename(tmp, &path)
}

const MAX_LEGACY_BYTES: u64 = 32 * 1024 * 1024;
fn read_bounded(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn legacy_stats(dir: &Path, id: &str) -> Option<SessionEditStats> {
    let session_id = store::SessionId::parse(id).ok()?;
    let originals = store::legacy::originals(dir, &session_id, MAX_LEGACY_BYTES).ok()?;
    let value: Value = serde_json::from_slice(&originals.snapshot).ok()?;
    let mut messages = value.get("messages")?.as_array()?.clone();
    // Fork snapshots contain their parent's transcript, which cannot be
    // attributed to this session. Unknown is better than a misleading total.
    if value.get("parent_id").is_some_and(|v| !v.is_null()) {
        return None;
    }
    if let Some(journal_bytes) = originals.journal {
        for line in journal_bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let entry: Value = serde_json::from_slice(line).ok()?;
            if let Some(appended) = entry.get("append_messages").and_then(Value::as_array) {
                messages.extend(appended.iter().cloned());
            }
        }
    }
    let mut stats = count_legacy_messages(&messages);
    stats.approximate |= value.get("compaction").is_some_and(|v| !v.is_null());
    Some(stats)
}

fn count_legacy_messages(messages: &[Value]) -> SessionEditStats {
    let mut calls = HashMap::new();
    let mut counted = HashSet::new();
    let mut stats = SessionEditStats::default();
    for message in messages {
        for block in message.get("content").and_then(Value::as_array).into_iter().flatten() {
            match block["type"].as_str() {
                Some("tool_use") => {
                    let name = block["name"].as_str().unwrap_or("").trim_start_matches("functions.");
                    if matches!(
                        name,
                        "write"
                            | "Write"
                            | "file_write"
                            | "write_file"
                            | "edit"
                            | "Edit"
                            | "file_edit"
                            | "edit_file"
                            | "multiedit"
                            | "patch"
                            | "apply_patch"
                            | "batch"
                    ) && let Some(id) = block["id"].as_str()
                    {
                        calls.insert(id, (name, &block["input"]));
                    }
                }
                Some("tool_result") if block["is_error"] != true => {
                    let Some(id) = block["tool_use_id"].as_str() else {
                        continue;
                    };
                    let Some((name, input)) = calls.get(id) else {
                        continue;
                    };
                    if !counted.insert(id) {
                        continue;
                    }
                    let text = block["content"].as_str().unwrap_or("");
                    if *name == "batch" {
                        if let Some(subcalls) = input["tool_calls"].as_array() {
                            for (index, call) in subcalls.iter().enumerate() {
                                let tool = call["tool"].as_str().unwrap_or("").trim_start_matches("functions.");
                                // Nested batches are unsupported by the tool itself.
                                if tool == "batch" {
                                    continue;
                                }
                                let header = format!("--- [{}] {} ---\n", index + 1, tool);
                                let Some(start) = text.find(&header).map(|at| at + header.len()) else {
                                    continue;
                                };
                                let body = &text[start..];
                                let body = body.split("\n--- [").next().unwrap_or(body);
                                let rows = vec![serde_json::json!({"content":[
                                    {"type":"tool_use","id":"sub","name":tool,"input":{}},
                                    {"type":"tool_result","tool_use_id":"sub","content":body,"is_error":body.starts_with("Error:")}
                                ]})];
                                let part = count_legacy_messages(&rows);
                                stats.added = stats.added.saturating_add(part.added);
                                stats.removed = stats.removed.saturating_add(part.removed);
                                stats.approximate |= part.approximate;
                            }
                        }
                        continue;
                    }
                    // Only count known success output, never proposed patches,
                    // failed tool responses, context windows or error excerpts.
                    let success = match *name {
                        "write" | "Write" | "file_write" | "write_file" => {
                            text.starts_with("Created ") || text.starts_with("Updated ")
                        }
                        "edit" | "Edit" | "file_edit" | "edit_file" => text.starts_with("Edited "),
                        "multiedit" => text.starts_with("Edited "),
                        _ => text.lines().any(|line| line.starts_with("✓ ")),
                    };
                    if !success {
                        continue;
                    }
                    stats.approximate = true;
                    let mut section_ok = !matches!(*name, "patch" | "apply_patch");
                    for line in text.lines() {
                        if line.starts_with("✓ ") {
                            section_ok = true;
                            continue;
                        }
                        if line.starts_with("✗ ") {
                            section_ok = false;
                            continue;
                        }
                        if !section_ok {
                            continue;
                        }
                        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
                        if digits == 0 {
                            continue;
                        }
                        match line.as_bytes().get(digits..) {
                            Some([b'+', b' ', ..]) => stats.added += 1,
                            Some([b'-', b' ', ..]) => stats.removed += 1,
                            _ => (),
                        }
                    }
                }
                _ => (),
            }
        }
    }
    stats
}

/// Identity of the original a cached estimate was computed from.
///
/// Discovery belongs to the store reader, so a canonical log invalidates the
/// cache when its size or modification stamp moves, exactly as a legacy
/// snapshot plus journal does. A session that no longer exists has no stamp and
/// therefore cannot keep serving a stale estimate.
type Stamp = Option<(u64, u128)>;
fn stamp(dir: &Path, id: &str) -> Stamp {
    let session_id = store::SessionId::parse(id).ok()?;
    let source = store::reader::open(&store_paths(dir), &session_id).ok()??;
    let modified = source
        .modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    Some((source.size, modified))
}
#[derive(Default)]
struct Cache {
    entries: HashMap<PathBuf, (Stamp, Option<SessionEditStats>)>,
    pending: HashSet<PathBuf>,
    queue: VecDeque<(PathBuf, String, PathBuf, Stamp)>,
    running: bool,
}
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));

/// Opt-in enrichment for a LOCAL daemon, including older running daemons.
/// Never call this for remote sessions. Uses HORON_HOME or ~/.horon. Exact
/// sidecars are cheap and read immediately. Legacy estimates load in background
/// (one background worker, 32 MiB per session, 512 queued/cached entries), so
/// callers should invoke this on periodic refresh. Missing, malformed, oversized
/// and forked legacy records remain unknown. Cache invalidates on size/mtime.
/// Existing API values win. No worktree, git, or transcript writes are performed.
pub fn enrich_sessions_from_local_edit_stats(sessions: &mut [SessionInfo]) {
    if let Some(dir) = sessions_dir() {
        enrich_sessions_from_edit_stats(sessions, &dir);
    }
}

/// Explicit session-directory variant of the local enrichment helper.
pub fn enrich_sessions_from_edit_stats(sessions: &mut [SessionInfo], dir: &Path) {
    for session in sessions {
        if session.edit_stats.is_some() || !valid_id(&session.session_id) {
            continue;
        }
        let id = &session.session_id;
        let sidecar = dir.join("edit-stats").join(format!("{id}.json"));
        if sidecar.exists() {
            session.edit_stats = read_bounded(&sidecar, 4096).and_then(|v| serde_json::from_slice(&v).ok());
            continue;
        }
        let key = dir.join(id);
        let current = stamp(dir, id);
        let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((previous, stats)) = cache.entries.get(&key) {
            session.edit_stats = *stats;
            if previous == &current {
                continue;
            }
        }
        if cache.pending.len() >= 512 || !cache.pending.insert(key.clone()) {
            continue;
        }
        cache.queue.push_back((dir.to_owned(), id.clone(), key, current));
        if !cache.running {
            cache.running = true;
            std::thread::spawn(scan_queue);
        }
    }
}

fn scan_queue() {
    loop {
        let work = {
            let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
            match cache.queue.pop_front() {
                Some(work) => work,
                None => {
                    cache.running = false;
                    return;
                }
            }
        };
        let (dir, id, key, current) = work;
        let stats = estimate_session_edit_stats(&dir, &id).map(|mut stats| {
            stats.approximate = true;
            stats
        });
        let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        cache.pending.remove(&key);
        if cache.entries.len() >= 512
            && let Some(key) = cache.entries.keys().next().cloned()
        {
            cache.entries.remove(&key);
        }
        cache.entries.insert(key, (current, stats));
    }
}
