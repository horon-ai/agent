//! Durable per-chain budget for automatic provider failover.
//!
//! One record per session lives at
//! `~/.horon/failover-budget/<safe-session-id>.json`. `chain_id` is the
//! unit of the budget (C6): a new run chain starts at zero and an attempt
//! counter never carries across chains, while the same chain keeps its count
//! across a process restart (IS-4).
//!
//! Load results are deliberately three-way. `Ok(None)` means no file, so this
//! is a first run and a fresh chain may start at zero. `Ok(Some(_))` restores
//! the stored chain and its attempt count. `Err(_)` means the state exists but
//! cannot be trusted, and the caller must treat the budget as exhausted
//! instead of resetting it: an unattended run must never be handed unlimited
//! retries because its accounting file was truncated, corrupt, or unreadable.

use horon_agent_time::Timestamp;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// Persisted attempt counter for one run chain of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FailoverBudget {
    pub session_id: String,
    pub chain_id: String,
    pub attempts: u32,
    pub updated_at: Timestamp,
}

/// Why a stored budget could not be trusted.
///
/// Both variants are conservative: callers must block automatic failover
/// rather than restart the count. They are separate so logs and the surfaced
/// event can say whether the file was malformed or unreachable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BudgetLoadError {
    /// The file exists but does not parse as a budget record, including a
    /// partially written file.
    Corrupt { path: PathBuf, detail: String },
    /// The file or its directory could not be read or written.
    Io { path: PathBuf, detail: String },
}

impl fmt::Display for BudgetLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Corrupt { path, detail } => {
                write!(f, "corrupt failover budget at {}: {detail}", path.display())
            }
            Self::Io { path, detail } => {
                write!(f, "failover budget is unreadable at {}: {detail}", path.display())
            }
        }
    }
}

impl std::error::Error for BudgetLoadError {}

/// Result of one attempt to spend an automatic-failover attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConsumeOutcome {
    /// The attempt was recorded; automatic failover may proceed.
    Allowed { attempts: u32 },
    /// The chain already spent its cap.
    Exhausted { attempts: u32 },
    /// The stored budget could not be trusted, so no attempt was recorded and
    /// automatic failover must stay blocked.
    Unavailable(BudgetLoadError),
}

/// In-memory projection of the persisted budget for the live agent.
///
/// It also remembers which session the projection belongs to. An `Agent` can
/// swap its session without being reconstructed, and a chain id from the old
/// session must never be spent against the new session's record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FailoverBudgetState {
    session_id: Option<String>,
    chain_id: Option<String>,
    attempts: u32,
    unknown: bool,
}

impl FailoverBudgetState {
    /// First run: no stored record, so begin a chain at zero.
    pub(crate) fn fresh(session_id: &str) -> Self {
        Self {
            session_id: Some(session_id.to_string()),
            chain_id: Some(new_chain_id()),
            attempts: 0,
            unknown: false,
        }
    }

    /// Normal restore: keep the stored chain and its attempt count.
    pub(crate) fn restored(budget: FailoverBudget) -> Self {
        Self {
            session_id: Some(budget.session_id),
            chain_id: Some(budget.chain_id),
            attempts: budget.attempts,
            unknown: false,
        }
    }

    /// The stored record exists but cannot be trusted.
    pub(crate) fn unreadable(session_id: &str) -> Self {
        Self {
            session_id: Some(session_id.to_string()),
            chain_id: None,
            attempts: 0,
            unknown: true,
        }
    }

    /// Whether this projection belongs to `session_id`.
    ///
    /// `false` means it was loaded for another session; the caller must restore
    /// from `session_id`'s record before reading a chain id or attempt count.
    pub(crate) fn belongs_to(&self, session_id: &str) -> bool {
        self.session_id.as_deref() == Some(session_id)
    }

    /// The chain the attempts are counted against, or `None` when no chain is
    /// known. A caller that needs one must start a new chain, never reuse
    /// another session's.
    pub(crate) fn chain_id(&self) -> Option<&str> {
        self.chain_id.as_deref()
    }

    /// Attempts recorded for the current chain, as last read or written.
    ///
    /// This is not a remaining count: compare it with the cap, and check
    /// [`Self::is_unknown`] first, because an untrusted budget reports a stale value.
    pub(crate) fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Whether the stored record could not be trusted.
    ///
    /// Callers must treat this as blocked and stop the run for a human, never as
    /// zero attempts used: the real count may already be at the cap.
    pub(crate) fn is_unknown(&self) -> bool {
        self.unknown
    }

    /// Adopt a count that was just persisted (or read back) for this chain.
    ///
    /// It changes the in-memory projection only and does not write to disk, so
    /// the caller must have persisted the value first or it is lost on restart.
    pub(crate) fn set_attempts(&mut self, attempts: u32) {
        self.attempts = attempts;
    }

    /// Keep the chain identity for reporting while marking the persisted state
    /// untrustworthy, so failover stays blocked for the rest of the run.
    pub(crate) fn set_unreadable_chain(&mut self, chain_id: String) {
        self.chain_id = Some(chain_id);
        self.unknown = true;
    }

    /// Mark the projection untrusted after a failed read or write, keeping the
    /// chain id and count for the report. Every later spend is refused, so the
    /// run stops for a human instead of retrying without accounting.
    pub(crate) fn mark_unknown(&mut self) {
        self.unknown = true;
    }
}

/// A new identity for a run chain. Each user prompt starts one.
pub(crate) fn new_chain_id() -> String {
    format!("chain-{}", uuid::Uuid::new_v4())
}

fn budget_dir() -> Result<PathBuf, BudgetLoadError> {
    crate::storage::horon_agent_dir()
        .map(|dir| dir.join("failover-budget"))
        .map_err(|error| BudgetLoadError::Io {
            path: PathBuf::from("failover-budget"),
            detail: format!("{error:#}"),
        })
}

/// Collapse anything outside `[A-Za-z0-9_-]` so a session id can never escape
/// the budget directory.
fn safe_session_id(session_id: &str) -> String {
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

/// The file holding `session_id`'s stored budget, inside the budget directory.
///
/// The id is folded to `[A-Za-z0-9_-]`, so it cannot escape that directory; two
/// ids that differ only in other characters share one file. `Err` means the
/// directory could not be located.
pub(crate) fn budget_path(session_id: &str) -> Result<PathBuf, BudgetLoadError> {
    Ok(budget_dir()?.join(format!("{}.json", safe_session_id(session_id))))
}

/// Read this session's stored budget.
///
/// `Ok(None)` is a first run. `Err` means the file is present but cannot be
/// trusted; callers must not overwrite it with a zeroed budget.
pub(crate) fn load(session_id: &str) -> Result<Option<FailoverBudget>, BudgetLoadError> {
    let path = budget_path(session_id)?;
    // Metadata, not `Path::exists`: `exists` folds every error into `false`,
    // which would turn an unreadable directory into a silent first run and
    // refund the whole budget.
    match std::fs::metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A missing primary is a first run only when no backup exists.
            // `write_json` leaves `<path>.bak` beside any record written more
            // than once, so a surviving backup proves the state existed and was
            // lost. Reporting a first run there restarts the chain at zero and
            // refunds every attempt already spent: the same refund as trusting
            // a stale backup, reached by deleting the primary instead.
            //
            // The backup is probed with `symlink_metadata` so the directory
            // entry itself is what counts: a dangling `<path>.bak` symlink is a
            // surviving backup, while following it to `NotFound` would report a
            // first run and refund the budget. The primary keeps `metadata`
            // because a symlink that resolves is a legitimate record.
            //
            // Known bound: a record written exactly once has no backup yet, so
            // deleting the primary right after a single consume is
            // indistinguishable from a first run and still yields `Ok(None)`.
            // Nothing on disk records that the attempt happened.
            let backup = path.with_extension("bak");
            return match std::fs::symlink_metadata(&backup) {
                Ok(_) => Err(BudgetLoadError::Corrupt {
                    path,
                    detail: format!("record is missing but a backup remains at {}", backup.display()),
                }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(BudgetLoadError::Io {
                    path: backup,
                    detail: error.to_string(),
                }),
            };
        }
        Err(error) => {
            return Err(BudgetLoadError::Io {
                path,
                detail: error.to_string(),
            });
        }
    }
    // Read the primary directly instead of going through
    // `crate::storage::read_json`.
    //
    // That helper falls back to `<path>.bak` when the primary is corrupt and
    // copies the backup over the primary. For a queue an older version beats a
    // lost one, but for an attempt counter it is a refund: `write_json` leaves
    // a backup holding the state from ONE WRITE EARLIER, so recovering it hands
    // back an attempt the run already spent and the cap can be bypassed by
    // corrupting the file. A stale-but-valid backup is exactly the wrong answer
    // here, so this module owns its read. Do not "fix" this back to the
    // recovering helper.
    let data = std::fs::read_to_string(&path).map_err(|error| BudgetLoadError::Io {
        path: path.clone(),
        detail: error.to_string(),
    })?;
    let budget: FailoverBudget = serde_json::from_str(&data).map_err(|error| BudgetLoadError::Corrupt {
        path: path.clone(),
        detail: error.to_string(),
    })?;
    // A body naming another session cannot be trusted as this session's
    // budget: its attempt count was spent by someone else.
    if budget.session_id != session_id {
        return Err(BudgetLoadError::Corrupt {
            path,
            detail: format!(
                "record names session {:?} but is stored for {:?}",
                budget.session_id, session_id
            ),
        });
    }
    Ok(Some(budget))
}

/// Write the record for `session_id`.
///
/// The caller's session owns the file, not the body: a body naming a different
/// session would otherwise spend attempts against a session that never made
/// them, so the mismatch is refused rather than written.
fn persist(session_id: &str, budget: &FailoverBudget) -> Result<(), BudgetLoadError> {
    let path = budget_path(session_id)?;
    if budget.session_id != session_id {
        return Err(BudgetLoadError::Corrupt {
            path,
            detail: format!(
                "refusing to write a record for session {:?} as session {:?}",
                budget.session_id, session_id
            ),
        });
    }
    crate::storage::write_json(&path, budget).map_err(|error| BudgetLoadError::Io {
        path,
        detail: format!("{error:#}"),
    })
}

/// Start `chain_id` at zero, reusing the stored record when it already names
/// this chain.
///
/// A stored record that cannot be read is propagated unchanged: beginning a
/// new chain must never clear an unknown state.
pub(crate) fn begin_chain(session_id: &str, chain_id: &str) -> Result<FailoverBudget, BudgetLoadError> {
    if let Some(current) = load(session_id)?
        && current.chain_id == chain_id
    {
        return Ok(current);
    }
    let budget = FailoverBudget {
        session_id: session_id.to_string(),
        chain_id: chain_id.to_string(),
        attempts: 0,
        updated_at: Timestamp::now(),
    };
    persist(session_id, &budget)?;
    Ok(budget)
}

/// Attempts to take a held budget lock before giving up.
const BUDGET_LOCK_ATTEMPTS: u32 = 100;
/// Delay between lock attempts (20ms x 100 = about 2 seconds of patience).
const BUDGET_LOCK_RETRY_DELAY: Duration = Duration::from_millis(20);

/// Exclusive lock over one session's stored budget.
///
/// The lock is a `<path>.lock` file beside the record rather than one lock for
/// the whole budget directory: only writers of the same session's record have
/// anything to serialize, and a daemon running many sessions must not queue
/// them behind each other. The lock is held by the open file itself and is
/// released in [`Drop`], so every return path frees it, errors included; no
/// part of this relies on process exit.
struct BudgetLock {
    file: std::fs::File,
}

impl BudgetLock {
    /// Take this session's lock, retrying a bounded number of times.
    ///
    /// A lock that cannot be taken is reported as an error and never as an
    /// implicit "go ahead": the caller turns it into
    /// [`ConsumeOutcome::Unavailable`], which blocks failover instead of
    /// allowing an attempt that could not be accounted for.
    fn acquire(session_id: &str, attempts: u32, delay: Duration) -> Result<Self, BudgetLoadError> {
        let path = budget_path(session_id)?.with_extension("lock");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| BudgetLoadError::Io {
                path: parent.to_path_buf(),
                detail: error.to_string(),
            })?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| BudgetLoadError::Io {
                path: path.clone(),
                detail: error.to_string(),
            })?;

        let mut attempt = 0;
        loop {
            attempt += 1;
            match file.try_lock() {
                Ok(()) => return Ok(Self { file }),
                Err(std::fs::TryLockError::WouldBlock) if attempt < attempts => std::thread::sleep(delay),
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(BudgetLoadError::Io {
                        path,
                        detail: format!(
                            "failover budget lock is still held after {attempts} attempts; another writer is updating this session's record"
                        ),
                    });
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(BudgetLoadError::Io {
                        path,
                        detail: error.to_string(),
                    });
                }
            }
        }
    }
}

impl Drop for BudgetLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Spend one attempt of `chain_id`, keeping the reason a caller must surface.
///
/// The read-modify-write runs under this session's lock so two writers cannot
/// both read the same count and persist `attempts + 1`, which would let the
/// chain spend more than `max`. A daemon and a resumed CLI writing one
/// session's record is the case this exists for.
pub(crate) fn try_consume(session_id: &str, chain_id: &str, max: u32) -> ConsumeOutcome {
    let _lock = match BudgetLock::acquire(session_id, BUDGET_LOCK_ATTEMPTS, BUDGET_LOCK_RETRY_DELAY) {
        Ok(lock) => lock,
        Err(error) => return ConsumeOutcome::Unavailable(error),
    };
    let mut budget = match load(session_id) {
        Ok(Some(budget)) => budget,
        Ok(None) => FailoverBudget {
            session_id: session_id.to_string(),
            chain_id: chain_id.to_string(),
            attempts: 0,
            updated_at: Timestamp::now(),
        },
        Err(error) => return ConsumeOutcome::Unavailable(error),
    };
    if budget.chain_id != chain_id {
        budget.chain_id = chain_id.to_string();
        budget.attempts = 0;
    }
    if budget.attempts >= max {
        return ConsumeOutcome::Exhausted {
            attempts: budget.attempts,
        };
    }
    budget.attempts += 1;
    budget.updated_at = Timestamp::now();
    if let Err(error) = persist(session_id, &budget) {
        return ConsumeOutcome::Unavailable(error);
    }
    ConsumeOutcome::Allowed {
        attempts: budget.attempts,
    }
}
