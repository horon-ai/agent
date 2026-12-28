//! Transcript scanning with an on-disk incremental cache.
//!
//! Scanning is the expensive part: there can be ~100k JSON transcripts totaling
//! several GB. We keep a sidecar cache (`~/.horon/cache/productivity/summaries.json`)
//! keyed by `(file_len, mtime_ns)` so a re-run only re-parses changed files.
//! Parsing of the changed set is parallelized with rayon.

use crate::model::SessionSummary;
use anyhow::Result;
use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::{
    EventGraph, SessionMetadata, SessionPaths,
    catalog::BRANCH_EXTENSION,
    reader::{self, SessionSource, SourceLayout},
};
use horon_agent_session_types::StoredMessage;
use horon_agent_time::{Date, Month, Timestamp};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// One cached entry: the file fingerprint plus the computed summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    len: u64,
    modified: std::time::SystemTime,
    summary: SessionSummary,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    /// Cache format version; bump to invalidate when summary semantics change.
    #[serde(default)]
    version: u32,
    entries: HashMap<String, CacheEntry>,
}

// Version 4 counts only what a person typed as a prompt, and a fork's own messages.
const CACHE_VERSION: u32 = 4;

fn cache_path() -> Result<PathBuf> {
    let dir = horon_agent_storage::horon_agent_dir()?
        .join("cache")
        .join("productivity");
    std::fs::create_dir_all(&dir).ok();
    Ok(dir.join("summaries.json"))
}

/// Result of a full scan: every session summary plus scan diagnostics.
pub struct ScanResult {
    pub summaries: Vec<SessionSummary>,
    pub scanned_files: u64,
    pub parse_errors: u64,
    pub cache_hits: u64,
    pub scan_secs: f64,
}

/// Scan all session transcripts, using and refreshing the incremental cache.
pub fn scan_all() -> Result<ScanResult> {
    let started = Instant::now();
    let home = horon_agent_storage::horon_agent_dir()?.canonicalize()?;
    let paths = SessionPaths::new(home.join("sessions"));

    // Load prior cache (best-effort; ignore corruption).
    let mut cache: Cache = std::fs::read(cache_path()?)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if cache.version != CACHE_VERSION {
        cache = Cache {
            version: CACHE_VERSION,
            entries: HashMap::new(),
        };
    }

    // One source per session, preferring the event log over a preserved snapshot.
    let files = reader::sources(&paths)?;

    let cache_hits = AtomicU64::new(0);
    let parse_errors = AtomicU64::new(0);

    // Parse (or reuse cache) in parallel. Returns (filename, entry).
    let results: Vec<(String, CacheEntry)> = files
        .par_iter()
        .filter_map(|source| {
            let name = source.session_id.as_str();
            if let Some(prev) = cache.entries.get(name)
                && prev.len == source.size
                && prev.modified == source.modified
            {
                cache_hits.fetch_add(1, Ordering::Relaxed);
                return Some((name.to_owned(), prev.clone()));
            }
            match read_summary(&home, &paths, source) {
                Ok(summary) => Some((
                    name.to_owned(),
                    CacheEntry {
                        len: source.size,
                        modified: source.modified,
                        summary,
                    },
                )),
                Err(_) => {
                    parse_errors.fetch_add(1, Ordering::Relaxed);
                    None
                }
            }
        })
        .collect();

    // Rebuild cache from this scan (drops entries for deleted files).
    let mut new_entries: HashMap<String, CacheEntry> = HashMap::with_capacity(results.len());
    let mut summaries: Vec<SessionSummary> = Vec::with_capacity(results.len());
    for (name, entry) in results {
        summaries.push(entry.summary.clone());
        new_entries.insert(name, entry);
    }
    let new_cache = Cache {
        version: CACHE_VERSION,
        entries: new_entries,
    };
    if let Ok(bytes) = serde_json::to_vec(&new_cache)
        && let Ok(path) = cache_path()
    {
        let _ = std::fs::write(path, bytes);
    }

    Ok(ScanResult {
        scanned_files: summaries.len() as u64,
        parse_errors: parse_errors.into_inner(),
        cache_hits: cache_hits.into_inner(),
        scan_secs: started.elapsed().as_secs_f64(),
        summaries,
    })
}

fn read_summary(home: &Path, paths: &SessionPaths, source: &SessionSource) -> Result<SessionSummary> {
    match source.layout {
        SourceLayout::Canonical => {
            let graph = EventGraph::open(paths, &source.session_id)?;
            let projection = graph.replay(None)?;
            Ok(summarize(
                projection.metadata(),
                projection.messages().iter().map(|row| &row.message),
            ))
        }
        SourceLayout::Legacy => {
            let snapshot = source.snapshot_source(home)?.read()?;
            Ok(summarize(&snapshot.metadata, &snapshot.messages))
        }
    }
}

fn summarize<'a>(metadata: &SessionMetadata, messages: impl IntoIterator<Item = &'a StoredMessage>) -> SessionSummary {
    let mut s = SessionSummary {
        created_at: Some(metadata.created_at.to_rfc3339()),
        updated_at: Some(metadata.updated_at.to_rfc3339()),
        working_dir: metadata.working_dir.clone(),
        project: metadata.working_dir.as_deref().map(project_name),
        provider_key: metadata.provider_key.clone(),
        model: metadata.model.clone(),
        ..Default::default()
    };
    let mut active_dates = std::collections::BTreeSet::new();
    let mut last = None;
    let child = metadata.parent_id.is_some();
    // An agent writes the prompt of a worker, a reviewer or the advisor.
    let typed_into = !child || metadata.extension(BRANCH_EXTENSION).is_some();
    for msg in messages {
        // A fork holds a copy of its parent's messages, which the parent counts.
        if child && msg.timestamp.is_some_and(|at| at < metadata.created_at) {
            continue;
        }
        let prompt = typed_into && is_prompt(msg);
        match msg.role {
            Role::User => s.user_msgs += u32::from(prompt),
            Role::Assistant => s.assistant_msgs += 1,
        }
        if let Some(at) = msg.timestamp {
            s.first_ts.get_or_insert_with(|| at.to_rfc3339());
            last = Some(at);
            record_local(at, &mut s, &mut active_dates);
        }
        if let Some(tu) = &msg.token_usage {
            s.input_tokens += tu.input_tokens;
            s.output_tokens += tu.output_tokens;
            s.cache_read_tokens += tu.cache_read_input_tokens.unwrap_or(0);
            s.cache_creation_tokens += tu.cache_creation_input_tokens.unwrap_or(0);
        }

        for block in &msg.content {
            match block {
                ContentBlock::Text { text, .. } => {
                    let len = text.chars().count() as u64;
                    match msg.role {
                        Role::User if prompt => s.user_chars += len,
                        Role::User => {}
                        Role::Assistant => s.assistant_chars += len,
                    }
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    count_tool(&mut s.tools, name, input);
                }
                ContentBlock::Image { .. } => s.images += 1,
                _ => {}
            }
        }
    }
    s.last_ts = last.map(|at| at.to_rfc3339());
    if active_dates.is_empty() {
        record_local(metadata.updated_at, &mut s, &mut active_dates);
    }

    s.active_dates = active_dates.into_iter().collect();
    s
}

/// Whether a person sent this message. The harness stores its reminders, its
/// notices, scheduled turns and every tool result under the user role too.
fn is_prompt(message: &StoredMessage) -> bool {
    let mut sent = false;
    for block in &message.content {
        match block {
            ContentBlock::ToolResult { .. } => return false,
            ContentBlock::Text { text, .. } => {
                let text = text.trim_start();
                if text.starts_with("<system-reminder>") || text.starts_with("[Scheduled task]\n") {
                    return false;
                }
                sent |= !text.is_empty();
            }
            ContentBlock::Image { .. } | ContentBlock::Audio { .. } => sent = true,
            _ => {}
        }
    }
    sent && message.role == Role::User && message.display_role.is_none()
}

/// Count one stored instant in the hour, weekday and day buckets it falls in
/// for the local calendar.
///
/// The offset comes from that instant, not from the clock now: a session
/// recorded before a daylight-saving change keeps the hour it was actually
/// written in, and a historical rule change moves the bucket with it.
///
/// The fields come from [`Timestamp::calendar_local`] rather than `local()`:
/// a stored leap second keeps the date, hour and weekday of the `:59` second it
/// is carried on, so a record written at `23:59:60` never lands in the next
/// minute or the next day.
fn record_local(at: Timestamp, s: &mut SessionSummary, dates: &mut std::collections::BTreeSet<String>) {
    let (local, _offset) = at.calendar_local();
    s.hour_hist[usize::from(local.hour)] += 1;
    dates.insert(local.date());
    if let Ok(month) = Month::try_from(local.month)
        && let Ok(date) = Date::from_calendar_date(local.year, month, local.day)
    {
        s.weekday_hist[usize::from(date.weekday().number_days_from_monday())] += 1;
    }
}

/// Expand a single tool invocation into the histogram. `batch` is special-cased
/// so the inner tool calls get individual credit.
fn count_tool(tools: &mut BTreeMap<String, u32>, name: &str, input: &serde_json::Value) {
    let canonical = canonical_tool_name(name);
    *tools.entry(canonical.to_string()).or_insert(0) += 1;

    if canonical == "batch"
        && let Some(calls) = input.get("tool_calls").and_then(|v| v.as_array())
    {
        for call in calls {
            if let Some(inner) = call.get("tool").and_then(|v| v.as_str()) {
                let inner_canon = canonical_tool_name(inner);
                *tools.entry(inner_canon.to_string()).or_insert(0) += 1;
            }
        }
    }
}

/// Count each tool under its canonical name, including calls through aliases.
fn canonical_tool_name(name: &str) -> &str {
    match name {
        "file_read" => "read",
        "file_write" => "write",
        "file_edit" => "edit",
        "file_grep" => "grep",
        "todowrite" => "todo",
        "websearch" => "web_search",
        "skill_manage" => "manage_skill",
        "bg" => "wait",
        other => other,
    }
}

fn project_name(working_dir: &str) -> String {
    let trimmed = working_dir.trim_end_matches('/');
    Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migrated_conversation_counts_once_and_keeps_its_activity() {
        let dir = tempfile::tempdir().expect("test home");
        let home = dir.path().canonicalize().expect("absolute home");
        let paths = SessionPaths::new(home.join("sessions"));
        horon_agent_storage::ensure_dir(paths.root()).expect("sessions dir");
        std::fs::write(
            paths.root().join("old.json"),
            r#"{
            "id":"old", "created_at":"2020-01-01T00:00:00Z", "updated_at":"2020-01-02T00:00:00Z",
            "messages":[{"id":"m1","role":"user","content":[{"type":"text","text":"한글"}]}]
        }"#,
        )
        .expect("write old conversation");
        let old = reader::sources(&paths).expect("discover snapshot");
        assert_eq!(read_summary(&home, &paths, &old[0]).expect("snapshot").user_chars, 2);
        old[0]
            .snapshot_source(&home)
            .expect("source")
            .migrate(&paths)
            .expect("migrate");
        let current = reader::sources(&paths).expect("discover migrated conversation");
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].layout, SourceLayout::Canonical);
        let result = read_summary(&home, &paths, &current[0]).expect("event log");
        assert_eq!((result.user_msgs, result.user_chars), (1, 2));
    }

    #[test]
    fn only_what_a_person_typed_is_a_prompt_and_a_fork_counts_its_own() {
        let at = |second: u32| format!("2026-01-01T00:00:{second:02}Z");
        let message = |second: u32, content: serde_json::Value| -> StoredMessage {
            serde_json::from_value(serde_json::json!({
                "id": format!("m{second}"), "role": "user", "timestamp": at(second), "content": content
            }))
            .expect("message")
        };
        let text = |text: &str| serde_json::json!([{ "type": "text", "text": text }]);
        let messages = [
            message(1, text("<system-reminder>\nturn context")),
            message(2, text("한글")),
            message(
                3,
                serde_json::json!([{ "type": "tool_result", "tool_use_id": "c", "content": "out" }]),
            ),
            message(4, text("[Scheduled task]\ncheck the build")),
            message(8, text("second")),
        ];
        let metadata = |parent: Option<&str>, branch: bool| -> SessionMetadata {
            let extensions = if branch {
                serde_json::json!({ BRANCH_EXTENSION: true })
            } else {
                serde_json::json!({})
            };
            serde_json::from_value(serde_json::json!({
                "created_at": at(if parent.is_some() { 5 } else { 0 }), "updated_at": at(9),
                "parent_id": parent, "legacy_extensions": extensions
            }))
            .expect("metadata")
        };
        let count = |metadata: &SessionMetadata| {
            let summary = summarize(metadata, &messages);
            (summary.user_msgs, summary.user_chars)
        };
        assert_eq!(count(&metadata(None, false)), (2, 8));
        assert_eq!(count(&metadata(Some("p"), true)), (1, 6), "a fork's copied messages");
        assert_eq!(count(&metadata(Some("p"), false)), (0, 0), "a worker's prompt");
    }
}
