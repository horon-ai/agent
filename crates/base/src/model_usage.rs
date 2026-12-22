//! Runtime-owned model usage. Historical picker selections are read separately.
//!
//! Agent turns with persisted responses are recorded prospectively in SQLite. A turn can have
//! many tool continuations but contributes at most once to each serving route.
//! A dedicated delta event refreshes client caches without taking an Agent lock
//! or rebuilding the full provider catalog after every response.
//!
//! The ledger is a statistic, not a record of the conversation: a reader treats
//! a missing row as unknown usage. It is therefore written beside the turn by a
//! short-lived worker, never in the turn's way, and SQLite confirms it to the
//! disk when it folds the log into the database instead of after every row.
use anyhow::Result;
use horon_agent_provider_core::{ModelRoute, ModelRouteApiMethod, Provider, ResolvedCredential};
use horon_agent_usage_types::ModelUsage;
use rusqlite::{Connection, OptionalExtension, config::DbConfig, params};
use serde::Deserialize;
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

type RouteKey = (String, String, String);

static USAGE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Cheap invalidation token for enriched catalogs, including other processes'
/// SQLite WAL writes and legacy picker selections. This never opens SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CatalogUsageRevision {
    generation: u64,
    files: Vec<(std::path::PathBuf, Option<UsageFileStamp>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct UsageFileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    /// Inode and change time where the platform reports them; both zero where
    /// it does not, so two stamps still compare equal exactly when the visible
    /// state does.
    identity: (u64, (i64, i64)),
}

fn usage_file_stamp(path: &Path) -> Option<UsageFileStamp> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            crate::logging::debug(&format!("Cannot inspect usage file {}: {error}", path.display()));
            return None;
        }
    };
    let modified = match metadata.modified() {
        Ok(modified) => Some(modified),
        Err(error) => {
            crate::logging::debug(&format!(
                "Usage file timestamp unavailable for {}: {error}",
                path.display()
            ));
            None
        }
    };
    let stamp = horon_agent_platform::fs::file_stamp(&metadata);
    Some(UsageFileStamp {
        len: metadata.len(),
        modified,
        identity: (stamp.inode, stamp.changed),
    })
}

pub fn catalog_usage_revision() -> CatalogUsageRevision {
    let mut paths = Vec::new();
    if let Ok(db) = path() {
        let mut wal = db.as_os_str().to_os_string();
        wal.push("-wal");
        paths.extend([db, wal.into()]);
    }
    if let Ok(dir) = crate::storage::app_config_dir() {
        paths.push(dir.join("model_picker_usage.json"));
    }
    usage_revision_for_paths(paths)
}

fn usage_revision_for_paths(paths: Vec<std::path::PathBuf>) -> CatalogUsageRevision {
    CatalogUsageRevision {
        generation: USAGE_GENERATION.load(std::sync::atomic::Ordering::Acquire),
        files: paths
            .into_iter()
            .map(|path| {
                let stamp = usage_file_stamp(&path);
                (path, stamp)
            })
            .collect(),
    }
}

fn key(model: &str, provider: &str, api_method: &str) -> RouteKey {
    let provider = horon_agent_provider_core::normalize_model_route_provider_label(provider);
    let provider = match provider.as_str() {
        "claude" => "anthropic",
        "google" => "gemini",
        "awsbedrock" => "bedrock",
        "githubcopilot" | "copilotcode" => "copilot",
        other => other,
    };
    (
        model.trim().to_string(),
        provider.to_string(),
        horon_agent_provider_core::RuntimeKey::from_api_method(&ModelRouteApiMethod::parse(api_method), provider)
            .stable_id(),
    )
}

/// Size at which [`fold`] moves the log into the database.
///
/// The next open reads the whole log, so it stays small; one turn writes three
/// or four pages, which puts one confirmed fold behind some thirty turns.
const LOG_BYTES_PER_FOLD: u64 = 512 * 1024;

/// Open the ledger for writing.
///
/// `synchronous=NORMAL` in WAL mode keeps the database consistent through a
/// power cut and can lose only the newest rows. SQLite's own folding is off,
/// on close because a process that records one turn and exits would otherwise
/// confirm the log, the database and the folder for that one row, and by size
/// because it leaves the log as long as it is: see [`fold`].
fn open(path: &Path, now: u64) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.pragma_update(None, "wal_autocheckpoint", 0)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    if !is_initialized(&db)? {
        initialize(&db, now)?;
    }
    Ok(db)
}

/// Move a log that has grown to [`LOG_BYTES_PER_FOLD`] into the database and
/// empty it.
///
/// Emptying is what makes this happen once. SQLite reuses a folded log only
/// from the connection that writes next, and forgets that it was folded when
/// the last one closes. The worker closes after its rows, so a log that is only
/// folded would be folded again for every row and never stop growing. While
/// another process reads the log it stays, and the next row tries again.
fn fold(db: &Connection, path: &Path) -> Result<()> {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    if std::fs::metadata(log)?.len() >= LOG_BYTES_PER_FOLD {
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    }
    Ok(())
}

/// Whether a previous open finished [`initialize`]: the index is the last
/// object it creates and the tracking row the last thing it writes.
fn is_initialized(db: &Connection) -> Result<bool> {
    let index: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name='turns_route')",
        [],
        |row| row.get(0),
    )?;
    if !index {
        return Ok(false);
    }
    let started: Option<u64> = db
        .query_row("SELECT started FROM tracking WHERE id=1", [], |row| row.get(0))
        .optional()?;
    Ok(started.is_some())
}

/// Create the ledger, without waiting for the disk: it holds no row yet, and
/// the first fold confirms the log and the database. A power cut before that
/// leaves an empty database or a log SQLite reads up to its last whole commit,
/// and the next [`open`] creates what is missing.
fn initialize(db: &Connection, now: u64) -> Result<()> {
    db.pragma_update(None, "synchronous", "OFF")?;
    let created = create_tables(db, now);
    db.pragma_update(None, "synchronous", "NORMAL")?;
    created
}

fn create_tables(db: &Connection, now: u64) -> Result<()> {
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS tracking (id INTEGER PRIMARY KEY CHECK(id=1), started INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS turns (
          turn_id TEXT NOT NULL, model TEXT NOT NULL, provider TEXT NOT NULL,
          api_method TEXT NOT NULL, last_used INTEGER NOT NULL,
          PRIMARY KEY(turn_id, model, provider, api_method));
        CREATE INDEX IF NOT EXISTS turns_route ON turns(model, provider, api_method);",
    )?;
    db.execute("INSERT OR IGNORE INTO tracking(id, started) VALUES(1, ?1)", [now])?;
    Ok(())
}

fn path() -> Result<std::path::PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join("model-usage-v1.sqlite3"))
}

fn now() -> u64 {
    horon_agent_time::Timestamp::now().timestamp().max(0) as u64
}

fn record_at(db: &Connection, turn_id: &str, route: &ModelRoute, timestamp: u64) -> Result<ModelUsage> {
    let (model, provider, method) = key(&route.model, &route.provider, &route.api_method);
    db.execute(
        "INSERT INTO turns(turn_id, model, provider, api_method, last_used)
        VALUES(?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(turn_id, model, provider, api_method)
        DO UPDATE SET last_used = MAX(last_used, excluded.last_used)",
        params![turn_id, model, provider, method, timestamp],
    )?;
    let started = db.query_row("SELECT started FROM tracking WHERE id=1", [], |row| row.get(0))?;
    Ok(db.query_row(
        "SELECT COUNT(*), MAX(last_used) FROM turns WHERE model=?1 AND provider=?2 AND api_method=?3",
        params![model, provider, method],
        |row| {
            Ok(ModelUsage {
                count: row.get(0)?,
                last_used_unix_secs: row.get(1)?,
                tracking_started_unix_secs: Some(started),
                ..Default::default()
            })
        },
    )?)
}

#[derive(Default, Deserialize)]
struct LegacyStore {
    version: u8,
    selections: HashMap<String, LegacyEntry>,
}
#[derive(Deserialize)]
struct LegacyEntry {
    count: u64,
    last_selected_unix_secs: u64,
}

fn legacy_selections(path: &Path) -> HashMap<RouteKey, ModelUsage> {
    let Ok(store) = crate::storage::read_json::<LegacyStore>(path) else {
        return HashMap::new();
    };
    if store.version != 1 {
        return HashMap::new();
    }
    let mut result: HashMap<RouteKey, ModelUsage> = HashMap::new();
    for (identity, entry) in store.selections {
        let parts: Vec<_> = identity.split('\u{1f}').collect();
        if parts.len() != 4 || entry.count == 0 {
            continue;
        }
        let usage = result.entry(key(parts[0], parts[1], parts[2])).or_default();
        usage.selection_count = usage.selection_count.saturating_add(entry.count);
        usage.last_selected_unix_secs = usage.last_selected_unix_secs.max(Some(entry.last_selected_unix_secs));
    }
    result
}

fn legacy() -> HashMap<RouteKey, ModelUsage> {
    crate::storage::app_config_dir()
        .ok()
        .map(|dir| legacy_selections(&dir.join("model_picker_usage.json")))
        .unwrap_or_default()
}

/// Recorded response-bearing turns grouped by stable authentication/runtime method.
/// A turn using several models through one method is counted once. This read-only
/// view never initializes tracking, reads transcripts, or exposes credential data.
/// Errors (including absent tracking) mean usage is unknown, not measured zero.
pub fn method_usage_counts() -> Result<HashMap<String, u64>> {
    method_usage_counts_at(&path()?)
}

fn method_usage_counts_at(path: &Path) -> Result<HashMap<String, u64>> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    let mut query = db.prepare("SELECT api_method, COUNT(DISTINCT turn_id) FROM turns GROUP BY api_method")?;
    Ok(query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<HashMap<String, u64>>>()?)
}

/// Add local usage to provider-owned catalog rows. Failure leaves usage unknown,
/// never fabricated zero. No transcript loading or historical inference occurs.
type RouteUsageRow = (RouteKey, u64, Option<u64>);

pub fn enrich_routes(routes: &mut [ModelRoute]) {
    let mut usage = legacy();
    let mut started: Option<u64> = None;
    let read = || -> Result<(u64, Vec<RouteUsageRow>)> {
        let db = Connection::open_with_flags(path()?, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let started = db.query_row("SELECT started FROM tracking WHERE id=1", [], |row| row.get(0))?;
        let mut query = db.prepare("SELECT model, provider, api_method, COUNT(*), MAX(last_used) FROM turns GROUP BY model, provider, api_method")?;
        let rows = query
            .query_map([], |row| {
                Ok(((row.get(0)?, row.get(1)?, row.get(2)?), row.get(3)?, row.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((started, rows))
    };
    if let Ok((start, rows)) = read() {
        started = Some(start);
        for (key, count, last_used) in rows {
            let entry = usage.entry(key).or_default();
            entry.count = count;
            entry.last_used_unix_secs = last_used;
        }
    }
    for route in routes {
        let mut entry = usage
            .get(&key(&route.model, &route.provider, &route.api_method))
            .cloned()
            .unwrap_or_default();
        entry.tracking_started_unix_secs = started;
        route.usage = (started.is_some() || entry.selection_count > 0).then_some(entry);
    }
}

/// The live serving identity of one response, credential mode and explicit
/// OpenRouter pin included, read when the response ends.
struct Serving {
    provider: Arc<dyn Provider>,
    model: String,
    display: String,
    method: Option<ModelRouteApiMethod>,
    pin: Option<String>,
    selected_method: Option<ModelRouteApiMethod>,
}

impl Serving {
    fn capture(provider: Arc<dyn Provider>, selected_method: Option<&str>) -> Self {
        let provider_name = horon_agent_provider_core::normalize_model_route_provider_label(provider.name());
        let method = match (provider_name.as_str(), provider.active_resolved_credential()) {
            ("claude" | "anthropic", Some(ResolvedCredential::ApiKey)) => Some("anthropic-api-key"),
            ("claude" | "anthropic", Some(ResolvedCredential::Oauth)) => Some("claude-oauth"),
            ("openai", Some(ResolvedCredential::ApiKey)) => Some("openai-api-key"),
            ("openai", Some(ResolvedCredential::Oauth)) => Some("openai-oauth"),
            ("copilot", _) => Some("copilot"),
            ("cursor", _) => Some("cursor"),
            ("bedrock", _) => Some("bedrock"),
            ("gemini", _) => Some("code-assist-oauth"),
            ("antigravity", _) => Some("antigravity-https"),
            _ => None,
        };
        Self {
            model: provider.model(),
            display: provider.display_name(),
            method: method.map(ModelRouteApiMethod::parse),
            pin: provider.explicit_provider_pin_for_current_model(),
            selected_method: selected_method.map(ModelRouteApiMethod::parse),
            provider,
        }
    }

    /// The catalog row of this identity. Ambiguous identities remain unrecorded
    /// rather than crediting an unrelated route.
    fn route(&self) -> Option<ModelRoute> {
        let mut candidates: Vec<_> = self
            .provider
            .model_routes()
            .into_iter()
            .filter(|route| {
                let same_model = route.model == self.model
                    || (route.api_method_kind().is_openrouter()
                        && crate::provider::openrouter_catalog_model_id(&self.model).as_deref()
                            == Some(route.model.as_str()));
                let same_provider = if let Some(pin) = &self.pin {
                    route.api_method_kind().is_openrouter() && route.provider.eq_ignore_ascii_case(pin)
                } else {
                    horon_agent_provider_core::model_route_provider_labels_match(&route.provider, &self.display)
                };
                let same_method = self
                    .method
                    .as_ref()
                    .is_none_or(|method| route.api_method_kind() == *method);
                same_model && same_provider && same_method
            })
            .collect();
        if candidates.len() > 1
            && let Some(method) = &self.selected_method
        {
            candidates.retain(|route| route.api_method_kind() == *method);
        }
        (candidates.len() == 1).then(|| candidates.remove(0))
    }
}

/// One response waiting to be written, and what to do with the new totals.
struct Record {
    path: std::path::PathBuf,
    turn_id: String,
    serving: Serving,
    /// Where a catalog refresh the route lookup starts can run.
    runtime: Result<tokio::runtime::Handle, tokio::runtime::TryCurrentError>,
    timestamp: u64,
    recorded: Box<dyn FnOnce(ModelRoute) + Send>,
}

/// Responses the worker has not taken yet, and whether a worker is running.
struct Pending {
    records: VecDeque<Record>,
    writing: bool,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending {
    records: VecDeque::new(),
    writing: false,
});
static SETTLED: Condvar = Condvar::new();

/// How long a closing session waits for its last rows; longer than the time a
/// write waits for another process's lock.
const SETTLE_LIMIT: Duration = Duration::from_secs(3);

fn pending() -> MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Record one persisted response within an agent turn. Repeated continuations
/// update recency but do not increment count. All interfaces use this same hook.
///
/// Returns at once: a worker finds the route of `provider` that served the
/// response, which lists every configured vendor's models, writes the row and
/// then calls `recorded` with the route and its new totals. A row that cannot be
/// written is logged.
pub fn record_turn(
    turn_id: &str,
    provider: Arc<dyn Provider>,
    selected_method: Option<&str>,
    recorded: impl FnOnce(ModelRoute) + Send + 'static,
) -> Result<()> {
    let record = Record {
        path: path()?,
        turn_id: turn_id.to_owned(),
        serving: Serving::capture(provider, selected_method),
        runtime: tokio::runtime::Handle::try_current(),
        timestamp: now(),
        recorded: Box::new(recorded),
    };
    let mut pending = pending();
    pending.records.push_back(record);
    if !pending.writing {
        std::thread::Builder::new()
            .name("horon-agent-model-usage".to_string())
            .spawn(write_pending)?;
        pending.writing = true;
    }
    Ok(())
}

/// Wait until every recorded response is written, so a process that exits
/// right after its turn does not leave the turn out of the ledger.
pub fn settle() {
    let pending = pending();
    if !pending.writing {
        return;
    }
    let (_pending, waited) = SETTLED
        .wait_timeout_while(pending, SETTLE_LIMIT, |pending| pending.writing)
        .unwrap_or_else(PoisonError::into_inner);
    if waited.timed_out() {
        crate::logging::warn("Model turn usage is still being written; the last turn may be missing from it");
    }
}

/// Write queued records until none is left, then end the worker.
fn write_pending() {
    let mut ledger: Option<(std::path::PathBuf, Connection)> = None;
    loop {
        let record = {
            let mut pending = pending();
            match pending.records.pop_front() {
                Some(record) => record,
                None => {
                    // Decided under the lock, so a record queued after this
                    // starts a worker of its own.
                    pending.writing = false;
                    SETTLED.notify_all();
                    return;
                }
            }
        };
        let Record {
            path,
            turn_id,
            serving,
            runtime,
            timestamp,
            recorded,
        } = record;
        let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
        let Some(mut route) = serving.route() else {
            continue;
        };
        match write_record(&mut ledger, path, &turn_id, &route, timestamp) {
            Ok(usage) => {
                route.usage = Some(usage);
                recorded(route);
            }
            Err(error) => {
                ledger = None;
                crate::logging::warn(&format!("Could not record model turn usage: {error}"));
            }
        }
    }
}

fn write_record(
    ledger: &mut Option<(std::path::PathBuf, Connection)>,
    path: std::path::PathBuf,
    turn_id: &str,
    route: &ModelRoute,
    timestamp: u64,
) -> Result<ModelUsage> {
    let db = match ledger.take() {
        Some((opened, db)) if opened == path => db,
        _ => open(&path, timestamp)?,
    };
    let (path, db) = ledger.insert((path, db));
    let mut usage = record_at(db, turn_id, route, timestamp)?;
    if let Err(error) = fold(db, path) {
        crate::logging::warn(&format!("Could not fold the log of model turn usage: {error}"));
    }
    USAGE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
    if let Some(selection) = legacy().get(&key(&route.model, &route.provider, &route.api_method)) {
        usage.selection_count = selection.selection_count;
        usage.last_selected_unix_secs = selection.last_selected_unix_secs;
    }
    Ok(usage)
}

#[cfg(test)]
#[path = "model_usage_tests.rs"]
mod tests;
