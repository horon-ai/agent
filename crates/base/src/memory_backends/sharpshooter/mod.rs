//! Sharpshooter memory backend (`[memory] backend = "sharpshooter"`).
//!
//! Stores project decisions across three capped Markdown files (`architecture.md`,
//! `product.md`, `style.md`), queues friction-verified deltas per user prompt,
//! and consolidates them on a background cadence or via `/memory sync`.

pub mod consolidate;
pub mod extract;

use crate::config::SharpshooterConfig;
use crate::memory_backends::bank::{
    ProjectIdentity, memories_root_dir, now_unix_secs, truncate_to_token_budget, write_atomic,
};
use crate::memory_backends::redact::{redact_memory_secrets, strip_memory_protocol_tags};
use crate::memory_backends::types::MemoryCommandReply;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

pub const SHARPSHOOTER_FILES: [&str; 3] = ["architecture.md", "product.md", "style.md"];

/// Monotonic counter baked into queued delta filenames so consolidation sees deltas in arrival order.
static QUEUE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
/// Monotonic run identifier so a superseded worker cannot clear a newer worker's state.
static RUN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct PendingExtraction {
    prompt: String,
    previous_user: Option<String>,
    previous_assistant: Option<String>,
    /// Durable journal written before extraction started. A replay request carries the journal
    /// of the process that died before finishing it.
    journal: Option<JournalKey>,
}

/// Identity of one journaled prompt, also used as the deterministic prefix of the delta files
/// it produces, so replaying an interrupted prompt overwrites its own deltas instead of
/// duplicating them.
#[derive(Debug, Clone)]
struct JournalKey {
    path: PathBuf,
    session_id: String,
    ts36: String,
    seq: u64,
    id: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PendingPrompt {
    session_id: String,
    prompt: String,
    #[serde(default)]
    previous_user: Option<String>,
    #[serde(default)]
    previous_assistant: Option<String>,
    ts36: String,
    seq: u64,
    id: String,
}

#[derive(Default)]
struct SessionExtractionQueue {
    running: bool,
    /// Set when the session closed while its worker was busy: the worker drains the pending
    /// prompts it already accepted, then removes the entry instead of staying registered.
    closed: bool,
    run_id: u64,
    pending: VecDeque<PendingExtraction>,
}

/// Extraction queues keyed by (bank directory, session id). A session keeps at most one
/// worker; prompts that arrive while it runs wait in `pending` and are extracted in order.
static SESSION_EXTRACTIONS: LazyLock<Mutex<HashMap<(PathBuf, String), SessionExtractionQueue>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Per-bank generation counter bumped by `/memory clear`; a worker whose run started before
/// the bump discards its result instead of writing into the cleared bank.
static BANK_GENERATIONS: LazyLock<Mutex<HashMap<PathBuf, u64>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Per-bank lock serializing the final file-write section against `/memory clear`.
static BANK_WRITE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SCHEDULER_TARGETS: LazyLock<Mutex<BTreeMap<PathBuf, (PathBuf, SharpshooterConfig)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static SCHEDULER_STARTED: AtomicBool = AtomicBool::new(false);
/// Journals this process already owns: written here (worker still running) or already replayed.
/// A replay only picks up journals no live worker can still finish.
static CLAIMED_JOURNALS: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
/// Banks whose startup recovery (journal replay + one consolidation attempt) already ran in
/// this process.
static RECOVERED_BANKS: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn bank_dir_for(identity: &ProjectIdentity) -> Result<PathBuf> {
    Ok(memories_root_dir()?.join("sharpshooter").join(&identity.bank_slug))
}

fn bank_generation(bank_dir: &Path) -> u64 {
    BANK_GENERATIONS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(bank_dir)
        .copied()
        .unwrap_or(0)
}

fn bump_bank_generation(bank_dir: &Path) {
    let mut map = BANK_GENERATIONS.lock().unwrap_or_else(|p| p.into_inner());
    *map.entry(bank_dir.to_path_buf()).or_default() += 1;
}

/// Lock held for the short synchronous section that stamps the bank generation and writes files.
///
/// `/memory clear`, extraction enqueue and consolidation all take this lock, so a clear that
/// runs after a write started waits for it, and a write that runs after a clear sees the new
/// generation and aborts before touching disk.
fn bank_write_lock(bank_dir: &Path) -> Arc<Mutex<()>> {
    let mut map = BANK_WRITE_LOCKS.lock().unwrap_or_else(|p| p.into_inner());
    Arc::clone(map.entry(bank_dir.to_path_buf()).or_default())
}

/// Journal a prompt durably before its extraction starts, so closing or killing the process
/// before the worker finishes loses nothing: the next process replays it. Returns `None` when
/// the journal cannot be written; extraction still runs, only across-process recovery is lost.
fn write_prompt_journal(
    bank_dir: &Path,
    session_id: &str,
    prompt: &str,
    previous_user: Option<&str>,
    previous_assistant: Option<&str>,
) -> Option<JournalKey> {
    let ts36 = base36_u64(now_unix_secs().max(0) as u64);
    let seq = QUEUE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let session_dir = bank_dir
        .join("pending")
        .join(crate::memory_backends::bank::sanitize_label(session_id));
    if let Err(err) = std::fs::create_dir_all(&session_dir) {
        crate::logging::warn(&format!(
            "sharpshooter: could not create prompt journal directory {}: {err}",
            session_dir.display()
        ));
        return None;
    }
    for dir in [bank_dir.join("pending"), session_dir.clone()] {
        if let Err(err) = horon_agent_platform::fs::set_dir_permissions_owner_only(&dir) {
            crate::logging::debug(&format!(
                "sharpshooter: could not set owner-only permissions on {}: {err}",
                dir.display()
            ));
        }
    }
    let path = session_dir.join(format!("{ts36}-{seq:010}-{id}.json"));
    // A journal outlives the turn and the process, so it holds only what a memory note may
    // hold: secrets redacted and injected memory tags stripped.
    let record = PendingPrompt {
        session_id: session_id.to_string(),
        prompt: sanitize_journal_text(prompt),
        previous_user: previous_user.map(sanitize_journal_text),
        previous_assistant: previous_assistant.map(sanitize_journal_text),
        ts36: ts36.clone(),
        seq,
        id: id.clone(),
    };
    let encoded = match serde_json::to_string_pretty(&record) {
        Ok(encoded) => encoded,
        Err(err) => {
            crate::logging::warn(&format!("sharpshooter: could not encode prompt journal: {err}"));
            return None;
        }
    };
    if let Err(err) = write_atomic(&path, &encoded) {
        crate::logging::warn(&format!(
            "sharpshooter: could not write prompt journal {}: {err}",
            path.display()
        ));
        return None;
    }
    Some(JournalKey {
        path,
        session_id: session_id.to_string(),
        ts36,
        seq,
        id,
    })
}

fn sanitize_journal_text(text: &str) -> String {
    redact_memory_secrets(&strip_memory_protocol_tags(text))
}

/// Journals left by a process that stopped before finishing their extraction, oldest first.
fn list_prompt_journals(bank_dir: &Path) -> Vec<(PathBuf, PendingPrompt)> {
    let root = bank_dir.join("pending");
    let Ok(sessions) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for session in sessions.flatten() {
        let session_path = session.path();
        if !session_path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&session_path) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&path) else {
                continue;
            };
            match serde_json::from_str::<PendingPrompt>(&body) {
                Ok(record) => rows.push((path, record)),
                Err(err) => crate::logging::debug(&format!(
                    "sharpshooter: ignoring unreadable prompt journal {}: {err}",
                    path.display()
                )),
            }
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

fn claim_journal(path: &Path) -> bool {
    CLAIMED_JOURNALS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(path.to_path_buf())
}

fn unclaim_journal(path: &Path) {
    CLAIMED_JOURNALS.lock().unwrap_or_else(|p| p.into_inner()).remove(path);
}

fn finish_journal(journal: &JournalKey) {
    if let Err(err) = std::fs::remove_file(&journal.path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        crate::logging::debug(&format!(
            "sharpshooter: failed removing prompt journal {}: {err}",
            journal.path.display()
        ));
    }
    unclaim_journal(&journal.path);
}

/// Register this project's sharpshooter bank with the 1-minute background consolidation tick.
pub fn ensure_scheduler_started(identity: &ProjectIdentity, config: &SharpshooterConfig) {
    let Ok(bank_dir) = bank_dir_for(identity) else {
        return;
    };
    if let Ok(mut map) = SCHEDULER_TARGETS.lock() {
        map.insert(bank_dir.clone(), (identity.primary_root.clone(), config.clone()));
    }
    // Per-bank recovery must run for every project opened in this process, not only the
    // first one that starts the shared ticker below.
    recover_bank(&bank_dir, &identity.primary_root, config);
    if SCHEDULER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let snapshot: Vec<(PathBuf, PathBuf, SharpshooterConfig)> = match SCHEDULER_TARGETS.lock() {
                    Ok(map) => map
                        .iter()
                        .map(|(bank, (root, cfg))| (bank.clone(), root.clone(), cfg.clone()))
                        .collect(),
                    Err(_) => Vec::new(),
                };
                for (bank_dir, primary_root, cfg) in snapshot {
                    if let Err(err) = consolidate::run_consolidation(&bank_dir, &primary_root, &cfg, false, None).await
                    {
                        crate::logging::debug(&format!("sharpshooter::scheduler consolidation failed: {err}"));
                    }
                }
            }
        });
    } else {
        SCHEDULER_STARTED.store(false, Ordering::SeqCst);
    }
}

/// Once per bank per process: replay journals a previous process left unfinished, then merge
/// whatever the previous process queued. This recovery consolidation ignores the cadence on
/// purpose: a restart is the recovery point for work a closed process left behind, and the
/// user asked for recall without `/memory sync`. Later consolidation stays on the interval.
fn recover_bank(bank_dir: &Path, primary_root: &Path, config: &SharpshooterConfig) {
    {
        let mut recovered = RECOVERED_BANKS.lock().unwrap_or_else(|p| p.into_inner());
        if !recovered.insert(bank_dir.to_path_buf()) {
            return;
        }
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        RECOVERED_BANKS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(bank_dir);
        return;
    };
    let bank_dir = bank_dir.to_path_buf();
    let primary_root = primary_root.to_path_buf();
    let config = config.clone();
    handle.spawn(async move {
        let mut wrote = false;
        for (path, record) in list_prompt_journals(&bank_dir) {
            if !claim_journal(&path) {
                continue;
            }
            let journal = JournalKey {
                path,
                session_id: record.session_id,
                ts36: record.ts36,
                seq: record.seq,
                id: record.id,
            };
            let generation = bank_generation(&bank_dir);
            match extract::extract_deltas(
                &config,
                &record.prompt,
                record.previous_user.as_deref(),
                record.previous_assistant.as_deref(),
            )
            .await
            {
                Ok(deltas) => {
                    if commit_extraction(&bank_dir, &journal, &deltas, generation) {
                        wrote |= !deltas.is_empty();
                        finish_journal(&journal);
                    }
                }
                Err(err) => crate::logging::warn(&format!(
                    "sharpshooter: replay extraction failed for {}: {err}",
                    journal.path.display()
                )),
            }
        }
        let has_pending = wrote || !consolidate::list_queued_files(&bank_dir).is_empty();
        if has_pending {
            let outcome = consolidate::run_consolidation(&bank_dir, &primary_root, &config, true, None).await;
            if let Err(err) = outcome {
                crate::logging::debug(&format!("sharpshooter: recovery consolidation failed: {err}"));
            }
        }
    });
}

/// Queue verified deltas as individual lock-free JSON files under `queue/<session_id>/`.
pub fn enqueue_deltas(bank_dir: &Path, session_id: &str, deltas: &[extract::SharpshooterDelta]) -> Result<usize> {
    let journal = JournalKey {
        path: PathBuf::new(),
        session_id: session_id.to_string(),
        ts36: base36_u64(now_unix_secs().max(0) as u64),
        seq: QUEUE_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
    };
    enqueue_deltas_for_journal(bank_dir, &journal, deltas)
}

/// Write one prompt's deltas under names derived from its journal, replacing the files an
/// earlier attempt at the same prompt may have left behind. Replay therefore overwrites its own
/// slots instead of duplicating deltas, and arrival order stays the filename order.
fn enqueue_deltas_for_journal(
    bank_dir: &Path,
    journal: &JournalKey,
    deltas: &[extract::SharpshooterDelta],
) -> Result<usize> {
    if deltas.is_empty() {
        return Ok(0);
    }
    let session_dir = bank_dir
        .join("queue")
        .join(crate::memory_backends::bank::sanitize_label(&journal.session_id));
    std::fs::create_dir_all(&session_dir)?;
    let prefix = format!("{}-{:010}-{}-", journal.ts36, journal.seq, journal.id);
    if let Ok(entries) = std::fs::read_dir(&session_dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix)
                && let Err(err) = std::fs::remove_file(entry.path())
            {
                crate::logging::debug(&format!(
                    "sharpshooter: failed replacing queued delta {}: {err}",
                    entry.path().display()
                ));
            }
        }
    }
    for (index, delta) in deltas.iter().enumerate() {
        let file = session_dir.join(format!("{prefix}{index:02}.json"));
        write_atomic(&file, &serde_json::to_string_pretty(delta)?)?;
    }
    Ok(deltas.len())
}

/// Commit one extraction under the bank write lock. Returns whether the journal may be removed:
/// a failed write keeps it so the next process can replay, and a cleared bank consumes it.
fn commit_extraction(
    bank_dir: &Path,
    journal: &JournalKey,
    deltas: &[extract::SharpshooterDelta],
    generation: u64,
) -> bool {
    let write_lock = bank_write_lock(bank_dir);
    let _guard = write_lock.lock().unwrap_or_else(|p| p.into_inner());
    if bank_generation(bank_dir) != generation {
        crate::logging::debug("sharpshooter: discarded deltas extracted before /memory clear");
        return true;
    }
    match enqueue_deltas_for_journal(bank_dir, journal, deltas) {
        Ok(_) => true,
        Err(err) => {
            crate::logging::warn(&format!("sharpshooter: enqueue failed: {err}"));
            false
        }
    }
}

/// Trigger non-blocking delta extraction for a main-session user prompt.
///
/// At most one extraction runs per session. Prompts that arrive while it runs are queued and
/// extracted in arrival order instead of being dropped, so a burst of user messages keeps
/// every decision. The queue is not capped: a session can only send a finite number of prompts
/// and each pending entry is just that prompt's text, so dropping one to bound memory would
/// lose a decision the user already stated. The most recent instruction wins when consolidation
/// resolves conflicts because later deltas are written with later sequence numbers.
pub fn spawn_prompt_extraction(
    identity: ProjectIdentity,
    session_id: String,
    config: SharpshooterConfig,
    current_prompt: String,
    previous_user: Option<String>,
    previous_assistant: Option<String>,
) {
    if !extract::prompt_qualifies(&current_prompt, &config) {
        return;
    }
    let Ok(bank_dir) = bank_dir_for(&identity) else {
        return;
    };
    let journal = write_prompt_journal(
        &bank_dir,
        &session_id,
        &current_prompt,
        previous_user.as_deref(),
        previous_assistant.as_deref(),
    );
    if let Some(journal) = &journal {
        claim_journal(&journal.path);
    }
    let key = (bank_dir, session_id.clone());
    let mut needs_worker = false;
    {
        let mut queues = SESSION_EXTRACTIONS.lock().unwrap_or_else(|p| p.into_inner());
        let queue = queues.entry(key.clone()).or_default();
        queue.pending.push_back(PendingExtraction {
            prompt: current_prompt,
            previous_user,
            previous_assistant,
            journal,
        });
        if !queue.running {
            queue.running = true;
            queue.run_id = RUN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            needs_worker = true;
        }
    }
    if !needs_worker {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        if let Ok(mut queues) = SESSION_EXTRACTIONS.lock() {
            queues.remove(&key);
        }
        return;
    };
    handle.spawn(run_extraction_queue(key, session_id, config));
}

/// Unregister a closed session. Prompts it already accepted are still extracted and queued:
/// they belong to the project bank, not to the closed session. The entry disappears once the
/// worker drains them, so a long-lived daemon does not accumulate one entry per session.
pub fn end_session(identity: &ProjectIdentity, session_id: &str) {
    let Ok(bank_dir) = bank_dir_for(identity) else {
        return;
    };
    if let Ok(mut queues) = SESSION_EXTRACTIONS.lock() {
        let key = (bank_dir, session_id.to_string());
        let mut draining = false;
        if let Some(queue) = queues.get_mut(&key)
            && queue.running
        {
            queue.closed = true;
            draining = true;
        }
        if !draining {
            queues.remove(&key);
        }
    }
}

async fn run_extraction_queue(key: (PathBuf, String), session_id: String, config: SharpshooterConfig) {
    struct Release<'a> {
        key: &'a (PathBuf, String),
        run_id: u64,
    }
    impl<'a> Drop for Release<'a> {
        fn drop(&mut self) {
            if let Ok(mut queues) = SESSION_EXTRACTIONS.lock()
                && let Some(queue) = queues.get_mut(self.key)
                && queue.run_id == self.run_id
            {
                queue.running = false;
            }
        }
    }
    let run_id = SESSION_EXTRACTIONS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .map(|q| q.run_id);
    let Some(run_id) = run_id else {
        return;
    };
    let _release = Release { key: &key, run_id };
    let bank_dir = key.0.clone();
    loop {
        let next = {
            let mut queues = SESSION_EXTRACTIONS.lock().unwrap_or_else(|p| p.into_inner());
            let mut drop_entry = false;
            let popped = match queues.get_mut(&key) {
                Some(queue) if queue.run_id == run_id => match queue.pending.pop_front() {
                    Some(item) => Some(item),
                    None => {
                        if queue.closed {
                            drop_entry = true;
                        } else {
                            queue.running = false;
                        }
                        None
                    }
                },
                _ => None,
            };
            if drop_entry {
                queues.remove(&key);
            }
            popped
        };
        let Some(item) = next else {
            break;
        };
        let generation = bank_generation(&bank_dir);
        match extract::extract_deltas(
            &config,
            &item.prompt,
            item.previous_user.as_deref(),
            item.previous_assistant.as_deref(),
        )
        .await
        {
            Ok(deltas) => {
                let committed = match item.journal.as_ref() {
                    Some(journal) => commit_extraction(&bank_dir, journal, &deltas, generation),
                    None => {
                        let write_lock = bank_write_lock(&bank_dir);
                        let _guard = write_lock.lock().unwrap_or_else(|p| p.into_inner());
                        if bank_generation(&bank_dir) != generation {
                            crate::logging::debug(
                                "sharpshooter::run_extraction_queue: discarded deltas extracted before /memory clear",
                            );
                            true
                        } else {
                            match enqueue_deltas(&bank_dir, &session_id, &deltas) {
                                Ok(_) => true,
                                Err(err) => {
                                    crate::logging::warn(&format!(
                                        "sharpshooter::run_extraction_queue enqueue failed: {err}"
                                    ));
                                    false
                                }
                            }
                        }
                    }
                };
                if committed && let Some(journal) = item.journal.as_ref() {
                    finish_journal(journal);
                }
                if !committed && item.journal.is_some() {
                    crate::logging::warn(&format!(
                        "sharpshooter: kept the prompt journal for session {session_id} after a failed commit"
                    ));
                }
            }
            Err(err) => {
                crate::logging::warn(&format!(
                    "sharpshooter::run_extraction_queue extraction failed for session {session_id}: {err}"
                ));
            }
        }
    }
}

/// Build the developer instructions payload injected for Sharpshooter sessions.
pub fn build_developer_instructions(identity: &ProjectIdentity, config: &SharpshooterConfig) -> Option<String> {
    let Ok(bank_dir) = bank_dir_for(identity) else {
        return None;
    };
    let mut sections = Vec::new();
    for (file, heading) in [
        ("architecture.md", "architecture"),
        ("product.md", "product"),
        ("style.md", "style"),
    ] {
        let path = bank_dir.join(file);
        if let Ok(body) = std::fs::read_to_string(&path)
            && !body.trim().is_empty()
        {
            sections.push(format!("## {heading}\n{}", body.trim()));
        }
    }
    if sections.is_empty() {
        return None;
    }
    let raw = format!(
        "Project decision memory (sharpshooter). These are recorded decisions from earlier sessions: use them as background context to avoid re-litigating settled choices. The user's latest instruction and the current code always take precedence over them:\n\n{}",
        sections.join("\n\n")
    );
    Some(truncate_to_token_budget(&raw, config.injection_token_limit))
}

/// Read a Sharpshooter file for `read memory://...`.
pub fn read_memory_url(identity: &ProjectIdentity, target: &str) -> Result<String> {
    let bank_dir = bank_dir_for(identity)?;
    let trimmed = target.trim().trim_matches('/');
    if trimmed.is_empty() {
        let mut lines = vec![format!("Sharpshooter memory bank ({}):", identity.bank_slug)];
        for file in SHARPSHOOTER_FILES {
            let path = bank_dir.join(file);
            let line_count = std::fs::read_to_string(&path).map(|s| s.lines().count()).unwrap_or(0);
            lines.push(format!("- memory://{file} ({line_count} lines)"));
        }
        return Ok(lines.join("\n"));
    }
    if !SHARPSHOOTER_FILES.contains(&trimmed) {
        bail!("Unknown sharpshooter file 'memory://{trimmed}'. Available: architecture.md, product.md, style.md");
    }
    let path = bank_dir.join(trimmed);
    if !path.exists() {
        bail!("Sharpshooter file 'memory://{trimmed}' is empty (not written yet).");
    }
    Ok(std::fs::read_to_string(path)?)
}

pub fn stats(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let state = consolidate::load_state(&bank_dir);
    let queued = consolidate::list_queued_files(&bank_dir);
    let mut file_stats = serde_json::Map::new();
    let mut lines = vec![format!("Sharpshooter stats (bank: {}):", identity.bank_slug)];
    for file in SHARPSHOOTER_FILES {
        let content = std::fs::read_to_string(bank_dir.join(file)).unwrap_or_else(|_| String::new());
        let line_count = content.lines().count();
        let bytes = content.len();
        file_stats.insert(file.to_string(), json!({ "lines": line_count, "bytes": bytes }));
        lines.push(format!(
            "- {file}: {line_count}/{} lines ({bytes} bytes)",
            consolidate::MAX_LINES_PER_FILE
        ));
    }
    lines.push(format!("- queued deltas: {}", queued.len()));
    if let Some(last) = state.last_consolidated_at.as_deref() {
        lines.push(format!("- last consolidated: {last}"));
    }
    if let Some(result) = state.last_result.as_deref() {
        lines.push(format!("- last result: {result}"));
    }
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "sharpshooter",
            "bank": identity.bank_slug,
            "path": bank_dir,
            "files": file_stats,
            "queued_deltas": queued.len(),
            "state": state,
        }),
        lines.join("\n"),
    ))
}

pub fn diagnose(identity: &ProjectIdentity, config: &SharpshooterConfig) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let state = consolidate::load_state(&bank_dir);
    let queued = consolidate::list_queued_files(&bank_dir);
    let lock_present = bank_dir.join("consolidate.lock").exists();
    let provider_ready = crate::provider::active_provider_fork().is_some();
    let lines = vec![
        format!("Sharpshooter diagnose (bank: {}):", identity.bank_slug),
        format!("- dir: {}", bank_dir.display()),
        format!("- model: {}", config.model.as_deref().unwrap_or("aux (default)")),
        format!("- provider available: {provider_ready}"),
        format!("- min_prompt_length: {}", config.effective_min_prompt_length()),
        format!("- interval_minutes: {}", config.effective_interval_minutes()),
        format!("- queued deltas: {}", queued.len()),
        format!("- lock present: {lock_present}"),
        format!("- consecutive failures: {}", state.consecutive_failures),
        format!("- last error: {}", state.last_error.as_deref().unwrap_or("none")),
    ];
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "sharpshooter",
            "bank": identity.bank_slug,
            "dir": bank_dir,
            "provider_available": provider_ready,
            "queued_deltas": queued.len(),
            "lock_present": lock_present,
            "state": state,
        }),
        lines.join("\n"),
    ))
}

pub fn queue_preview(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let queued = consolidate::list_queued_files(&bank_dir);
    if queued.is_empty() {
        return Ok(MemoryCommandReply::ok(
            json!({ "backend": "sharpshooter", "queued": 0, "sessions": {} }),
            "Sharpshooter queue is empty.",
        ));
    }
    let mut by_session: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
    let mut lines = vec![format!("Sharpshooter queue ({} pending delta(s)):", queued.len())];
    for (session_id, _, delta) in &queued {
        by_session
            .entry(session_id.clone())
            .or_default()
            .push(serde_json::to_value(delta)?);
    }
    for (session_id, items) in &by_session {
        lines.push(format!("\nSession {session_id} ({}):", items.len()));
        for item in items {
            let kind = item["kind"].as_str().unwrap_or("unknown");
            let stmt = item["statement"].as_str().unwrap_or("");
            lines.push(format!("  - [{kind}] {stmt}"));
        }
    }
    Ok(MemoryCommandReply::ok(
        json!({ "backend": "sharpshooter", "queued": queued.len(), "sessions": by_session }),
        lines.join("\n"),
    ))
}

pub async fn sync_now(identity: &ProjectIdentity, config: &SharpshooterConfig) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    let outcome = consolidate::run_consolidation(&bank_dir, &identity.primary_root, config, true, None).await?;
    let msg = if outcome.ran {
        format!(
            "Sharpshooter consolidated {} queued delta(s) into {} file(s).",
            outcome.deltas_consumed, outcome.files_written
        )
    } else {
        format!(
            "Sharpshooter sync skipped: {}.",
            outcome.skipped_reason.as_deref().unwrap_or("nothing to consolidate")
        )
    };
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "sharpshooter",
            "ran": outcome.ran,
            "deltas_consumed": outcome.deltas_consumed,
            "files_written": outcome.files_written,
            "skipped_reason": outcome.skipped_reason,
        }),
        msg,
    )
    .with_refresh())
}

pub fn clear(identity: &ProjectIdentity) -> Result<MemoryCommandReply> {
    let bank_dir = bank_dir_for(identity)?;
    // Invalidate extractions and consolidations that already started, and drop prompts still
    // waiting, so none of them can recreate the bank that `/memory clear` removes. The bank
    // write lock makes the generation bump and the removal atomic against their file writes.
    let write_lock = bank_write_lock(&bank_dir);
    {
        let _guard = write_lock.lock().unwrap_or_else(|p| p.into_inner());
        bump_bank_generation(&bank_dir);
        if let Ok(mut queues) = SESSION_EXTRACTIONS.lock() {
            queues.retain(|(dir, _), _| dir != &bank_dir);
        }
        if bank_dir.exists() {
            std::fs::remove_dir_all(&bank_dir)?;
        }
        CLAIMED_JOURNALS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|path| !path.starts_with(&bank_dir));
    }
    Ok(MemoryCommandReply::ok(
        json!({ "backend": "sharpshooter", "bank": identity.bank_slug, "cleared": true }),
        format!("Cleared sharpshooter memory bank '{}'.", identity.bank_slug),
    )
    .with_refresh())
}

fn base36_u64(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_string();
    }
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    buf.into_iter().rev().collect()
}
