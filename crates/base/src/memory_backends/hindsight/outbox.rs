//! Durable local outbox for Hindsight writes (`$HORON_HOME/hindsight-outbox/<dest_hash>/`).
//!
//! Writes secret-redacted, token-free events atomically before sending, batches up to 16
//! items grouped by identical tag set, quarantines HTTP 400/413/422, corrupt files, and
//! 7-day-old events into `quarantine/`, expires quarantine entries after 30 days, and uses
//! exponential backoff on transient failures.

use super::client::{HindsightApi, HindsightHttpError, HindsightRetainPayloadItem};
use crate::memory_backends::bank::{hindsight_outbox_root_dir, now_unix_secs, short_sha256, write_atomic};
use crate::memory_backends::redact::redact_memory_secrets;
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const OUTBOX_MAX_FILES: usize = 1000;
pub const OUTBOX_BATCH_SIZE: usize = 16;
const OUTBOX_TTL_SECS: i64 = 7 * 86_400;
const QUARANTINE_TTL_SECS: i64 = 30 * 86_400;
const BACKOFF_CAP_SECS: i64 = 300;

static SEQUENCE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxEvent {
    pub id: String,
    pub sequence: u64,
    pub created_unix: i64,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_attempt_unix: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct OutboxDrainOutcome {
    pub sent: usize,
    pub quarantined: usize,
    pub deferred: usize,
    pub pending_remaining: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OutboxCounts {
    pub pending: usize,
    pub quarantined: usize,
}

#[derive(Debug, Clone)]
pub struct HindsightOutbox {
    dir: PathBuf,
    quarantine_dir: PathBuf,
}

impl HindsightOutbox {
    pub fn for_destination(api_url: &str, bank_id: &str) -> Result<Self> {
        let dest_hash = short_sha256(&format!("{}|{}", api_url.trim_end_matches('/'), bank_id), 16);
        let dir = hindsight_outbox_root_dir()?.join(dest_hash);
        let quarantine_dir = dir.join("quarantine");
        ensure_private_dir(&dir)?;
        Ok(Self { dir, quarantine_dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn quarantine_dir(&self) -> &Path {
        &self.quarantine_dir
    }

    /// Atomically persist one secret-redacted event (never storing bearer tokens).
    pub fn enqueue(&self, content: &str, context: Option<&str>, tags: Vec<String>) -> Result<OutboxEvent> {
        ensure_private_dir(&self.dir)?;
        let clean_content = redact_memory_secrets(content.trim());
        let clean_context = context
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(redact_memory_secrets);
        let mut clean_tags: Vec<String> = tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        clean_tags.sort();
        clean_tags.dedup();

        let seq = SEQUENCE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let now = now_unix_secs();
        let hash_seed = format!("{now}:{seq}:{clean_content}:{}", uuid::Uuid::new_v4().simple());
        let id = format!("omp-retain-{}", short_sha256(&hash_seed, 32));
        let event = OutboxEvent {
            id: id.clone(),
            sequence: seq,
            created_unix: now,
            content: clean_content,
            context: clean_context,
            tags: clean_tags,
            attempts: 0,
            next_attempt_unix: 0,
            last_error: None,
        };
        let path = self.dir.join(format!("{id}.json"));
        write_atomic(&path, &serde_json::to_string_pretty(&event)?)?;
        self.enforce_caps_and_ttl(now);
        Ok(event)
    }

    pub fn counts(&self) -> OutboxCounts {
        let pending = list_json_files(&self.dir).len();
        let quarantined = list_json_files(&self.quarantine_dir).len();
        OutboxCounts { pending, quarantined }
    }

    /// Drain ready events in batches of up to 16 grouped by identical tag sets.
    ///
    /// Only one drainer per destination runs at a time: sessions and processes
    /// share the outbox, so a second drainer reports the remaining events as
    /// deferred instead of sending and deleting the same files concurrently.
    /// A lock that cannot be taken for any other reason fails the drain and
    /// leaves the queue untouched, because sending unserialized could duplicate it.
    pub async fn drain(&self, api: &HindsightApi, bank_id: &str, ignore_backoff: bool) -> Result<OutboxDrainOutcome> {
        let _drain_lock = match self.acquire_drain_lock() {
            DrainLock::Acquired(file) => file,
            DrainLock::Contended => {
                let pending = list_json_files(&self.dir).len();
                return Ok(OutboxDrainOutcome {
                    sent: 0,
                    quarantined: 0,
                    deferred: pending,
                    pending_remaining: pending,
                });
            }
            DrainLock::Unavailable(err) => {
                return Err(anyhow!(
                    "hindsight outbox drain lock unavailable for {}: {err}",
                    self.dir.display()
                ));
            }
        };
        let mut outcome = OutboxDrainOutcome::default();
        let now = now_unix_secs();
        self.enforce_caps_and_ttl(now);

        let files = list_json_files(&self.dir);
        let mut parsed_entries: Vec<(PathBuf, OutboxEvent)> = Vec::new();
        for path in files {
            let parsed = match std::fs::read_to_string(&path) {
                Ok(raw) => match serde_json::from_str::<OutboxEvent>(&raw) {
                    Ok(ev) => Some(ev),
                    Err(err) => {
                        crate::logging::warn(&format!(
                            "hindsight::outbox: quarantining malformed JSON {}: {err}",
                            path.display()
                        ));
                        None
                    }
                },
                Err(err) => {
                    crate::logging::warn(&format!("hindsight::outbox: failed reading {}: {err}", path.display()));
                    None
                }
            };
            match parsed {
                Some(ev) => {
                    if now.saturating_sub(ev.created_unix) > OUTBOX_TTL_SECS {
                        self.move_to_quarantine(&path, "expired_ttl_7d");
                        outcome.quarantined += 1;
                    } else if !ignore_backoff && ev.next_attempt_unix > now {
                        outcome.deferred += 1;
                    } else {
                        parsed_entries.push((path, ev));
                    }
                }
                None => {
                    self.move_to_quarantine(&path, "corrupt_json");
                    outcome.quarantined += 1;
                }
            }
        }

        parsed_entries.sort_by(|a, b| a.1.sequence.cmp(&b.1.sequence).then_with(|| a.0.cmp(&b.0)));

        // Group consecutive or matching tag sets up to OUTBOX_BATCH_SIZE (16).
        let mut idx = 0usize;
        while idx < parsed_entries.len() {
            let group_tags = parsed_entries[idx].1.tags.clone();
            let mut batch: Vec<(PathBuf, OutboxEvent)> = Vec::new();
            let mut next_idx = idx;
            while next_idx < parsed_entries.len() && batch.len() < OUTBOX_BATCH_SIZE {
                if parsed_entries[next_idx].1.tags == group_tags {
                    batch.push(parsed_entries[next_idx].clone());
                    next_idx += 1;
                } else {
                    break;
                }
            }
            idx = next_idx;

            let items: Vec<HindsightRetainPayloadItem> = batch
                .iter()
                .map(|(_, ev)| HindsightRetainPayloadItem {
                    content: ev.content.clone(),
                    context: ev.context.clone(),
                    document_id: Some(ev.id.clone()),
                    update_mode: Some("replace".to_string()),
                    tags: ev.tags.clone(),
                })
                .collect();

            match api.retain_batch(bank_id, &items, &group_tags, false).await {
                Ok(_) => {
                    for (path, _) in &batch {
                        if let Err(err) = std::fs::remove_file(path) {
                            crate::logging::debug(&format!(
                                "hindsight::outbox: failed removing drained file {}: {err}",
                                path.display()
                            ));
                        }
                    }
                    outcome.sent += batch.len();
                }
                Err(err) => {
                    let is_quarantine = err
                        .downcast_ref::<HindsightHttpError>()
                        .is_some_and(HindsightHttpError::is_quarantine_status);
                    if is_quarantine {
                        for (path, _) in &batch {
                            self.move_to_quarantine(path, &err.to_string());
                        }
                        outcome.quarantined += batch.len();
                    } else {
                        for (path, mut ev) in batch {
                            ev.attempts = ev.attempts.saturating_add(1);
                            let delay = (1_i64 << ev.attempts.min(9)).min(BACKOFF_CAP_SECS);
                            ev.next_attempt_unix = now.saturating_add(delay);
                            ev.last_error = Some(redact_memory_secrets(&err.to_string()));
                            if let Ok(json_str) = serde_json::to_string_pretty(&ev)
                                && let Err(write_err) = write_atomic(&path, &json_str)
                            {
                                crate::logging::warn(&format!(
                                    "hindsight::outbox: failed persisting backoff for {}: {write_err}",
                                    path.display()
                                ));
                            }
                            outcome.deferred += 1;
                        }
                    }
                }
            }
        }

        outcome.pending_remaining = list_json_files(&self.dir).len();
        Ok(outcome)
    }

    fn acquire_drain_lock(&self) -> DrainLock {
        let path = self.dir.join(".drain.lock");
        let file = match std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(err) => return DrainLock::Unavailable(err),
        };
        match file.try_lock() {
            Ok(()) => {
                if let Err(err) = horon_agent_platform::fs::set_file_permissions_owner_only(&path) {
                    crate::logging::debug(&format!(
                        "hindsight::outbox: failed setting 0600 on {}: {err}",
                        path.display()
                    ));
                }
                DrainLock::Acquired(file)
            }
            Err(std::fs::TryLockError::WouldBlock) => DrainLock::Contended,
            Err(std::fs::TryLockError::Error(err)) => DrainLock::Unavailable(err),
        }
    }

    fn enforce_caps_and_ttl(&self, now: i64) {
        // Expire quarantine entries older than 30 days.
        for path in list_json_files(&self.quarantine_dir) {
            let expired = match std::fs::metadata(&path).and_then(|m| m.modified()) {
                Ok(modified) => match modified.duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => now.saturating_sub(d.as_secs() as i64) > QUARANTINE_TTL_SECS,
                    Err(_) => false,
                },
                Err(_) => false,
            };
            if expired && let Err(err) = std::fs::remove_file(&path) {
                crate::logging::debug(&format!(
                    "hindsight::outbox: failed removing expired quarantine file {}: {err}",
                    path.display()
                ));
            }
        }
        // Enforce 1000-file pending cap by moving oldest overflow files to quarantine.
        let mut pending = list_json_files(&self.dir);
        if pending.len() > OUTBOX_MAX_FILES {
            pending.sort();
            let overflow = pending.len() - OUTBOX_MAX_FILES;
            for path in pending.into_iter().take(overflow) {
                self.move_to_quarantine(&path, "outbox_cap_overflow");
            }
        }
    }

    fn move_to_quarantine(&self, path: &Path, reason: &str) {
        if let Err(err) = ensure_private_dir(&self.quarantine_dir) {
            crate::logging::warn(&format!("hindsight::outbox: quarantine dir error ({reason}): {err}"));
            return;
        }
        if let Some(name) = path.file_name() {
            let target = self.quarantine_dir.join(name);
            if let Err(err) = std::fs::rename(path, &target) {
                crate::logging::warn(&format!(
                    "hindsight::outbox: failed moving {} to quarantine ({reason}): {err}",
                    path.display()
                ));
            }
        }
    }
}

enum DrainLock {
    Acquired(std::fs::File),
    Contended,
    Unavailable(std::io::Error),
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    if let Err(err) = horon_agent_platform::fs::set_dir_permissions_owner_only(path) {
        crate::logging::debug(&format!(
            "hindsight::outbox: failed setting 0700 on {}: {err}",
            path.display()
        ));
    }
    Ok(())
}

fn list_json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect()
}
