//! Settings an administrator fixes for everyone who uses a machine.
//!
//! One TOML file with the keys of `config.toml`, in a folder only an
//! administrator writes ([`path`]). Its values are put over the user's file, the
//! run overlays, the flags and the environment: tables merge key by key, any
//! other value replaces what was there.
//!
//! A mistake in the file must not lift a policy. A file that is there but cannot
//! be read or applied stops a start ([`Config::check_managed`]), and a process
//! that is running stays on what the file said before.

use super::{Config, collect_unknown_config_keys, overlay};
use anyhow::{Context, ensure};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use toml::{Table, Value};

/// What the last file that could be applied said.
static IN_FORCE: Mutex<Option<Arc<Table>>> = Mutex::new(None);

fn in_force() -> MutexGuard<'static, Option<Arc<Table>>> {
    IN_FORCE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn path() -> PathBuf {
    horon_agent_platform::paths::managed_config_dir().join("managed.toml")
}

/// Tells one version of the file from the next.
pub(in crate::config) fn stamp() -> Option<crate::skill::FileStamp> {
    match crate::skill::FileStamp::capture_if_file(&path()) {
        Ok(stamp) => stamp,
        // Reading it will fail too, and says why.
        Err(_) => None,
    }
}

impl Config {
    /// Fail when the administrator's file is there but cannot be applied.
    ///
    /// # Errors
    /// Names the file and what is wrong in it.
    pub fn check_managed() -> anyhow::Result<()> {
        read(&path()).map(drop)
    }

    /// The administrator's file, when it fixes the setting `key`.
    pub fn managed_file_for(key: &str) -> Option<PathBuf> {
        let table = in_force().clone()?;
        find(&table, key).map(|_| path())
    }
}

/// Put the administrator's settings over `config`.
pub(in crate::config) fn enforce(config: &mut Config) {
    let table = {
        let mut in_force = in_force();
        match read(&path()) {
            Ok(table) => *in_force = table.map(Arc::new),
            Err(error) => crate::logging::error(&format!("{error:#}; the settings it held before stay in force")),
        }
        in_force.clone()
    };
    let Some(table) = table else {
        return;
    };
    let applied = apply(config, &table).or_else(|error| {
        // On their own the settings are fine, so something of the user's is in
        // their way, and it is the one to give in.
        crate::logging::error(&format!(
            "Your settings do not fit those of {} and are left out: {error:#}",
            path().display()
        ));
        apply(&Config::default(), &table)
    });
    match applied {
        Ok(applied) => *config = applied,
        Err(error) => crate::logging::error(&format!("Cannot apply {}: {error:#}", path().display())),
    }
}

/// The settings of the file at `path`, or `None` when there is none.
fn read(path: &Path) -> anyhow::Result<Option<Table>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("Cannot read {}", path.display())),
    };
    let table: Table = text
        .parse()
        .with_context(|| format!("Cannot parse {}", path.display()))?;
    check(&table).with_context(|| format!("Cannot apply {}", path.display()))?;
    Ok(Some(table))
}

fn apply(config: &Config, table: &Table) -> anyhow::Result<Config> {
    let mut document = Table::try_from(config)?;
    overlay::merge(&mut document, table.clone());
    let mut applied: Config = Value::Table(document).try_into()?;
    applied.prewalk.validate()?;
    // For a warning only, and no part of the document.
    applied
        .storage
        .unrecognized_sync
        .clone_from(&config.storage.unrecognized_sync);
    Ok(applied)
}

/// Fail unless every setting in `table` takes effect.
fn check(table: &Table) -> anyhow::Result<()> {
    for key in ["language", "timezone"] {
        // The one in `[display]` wins over it, so a user could undo it.
        ensure!(!table.contains_key(key), "write {key} under [display]");
    }
    let unknown = collect_unknown_config_keys(&Value::Table(table.clone()))?;
    ensure!(unknown.is_empty(), "unknown: {}", unknown.join(", "));
    let applied = Table::try_from(apply(&Config::default(), table)?)?;
    let mut lost = Vec::new();
    find_lost(table, &applied, "", &mut lost);
    ensure!(lost.is_empty(), "not a value this version knows: {}", lost.join(", "));
    Ok(())
}

/// Collect the settings of `wanted` that `applied` does not hold.
///
/// Many settings read a value they do not know as their default. In a user's file
/// that is lenient; here it would drop a policy without a word.
fn find_lost(wanted: &Table, applied: &Table, prefix: &str, lost: &mut Vec<String>) {
    for (key, value) in wanted {
        let name = format!("{prefix}{key}");
        match (value, applied.get(key)) {
            (Value::Table(wanted), Some(Value::Table(applied))) => {
                find_lost(wanted, applied, &format!("{name}."), lost);
            }
            (value, applied) if holds(value, applied) => {}
            _ => lost.push(format!("{name} = {value}")),
        }
    }
}

fn holds(wanted: &Value, applied: Option<&Value>) -> bool {
    match (wanted, applied) {
        // An empty list or table is left out when it is written.
        (Value::Table(wanted), None) => wanted.is_empty(),
        (Value::Array(wanted), None) => wanted.is_empty(),
        (_, None) => false,
        (Value::Table(wanted), Some(Value::Table(applied))) => {
            wanted.iter().all(|(key, value)| holds(value, applied.get(key)))
        }
        (Value::Array(wanted), Some(Value::Array(applied))) => {
            wanted.len() == applied.len()
                && wanted
                    .iter()
                    .zip(applied)
                    .all(|(wanted, applied)| holds(wanted, Some(applied)))
        }
        (Value::Integer(wanted), Some(Value::Float(applied))) => close(*wanted as f64, *applied),
        (Value::Float(wanted), Some(Value::Float(applied))) => close(*wanted, *applied),
        (wanted, Some(applied)) => wanted == applied,
    }
}

/// Whether two numbers differ by no more than a setting of half the precision.
fn close(wanted: f64, applied: f64) -> bool {
    (wanted - applied).abs() <= wanted.abs() * 1e-6
}

fn find<'a>(table: &'a Table, key: &str) -> Option<&'a Value> {
    let key = match key {
        "language" => "display.language",
        "timezone" => "display.timezone",
        key => key,
    };
    let mut parts = key.split('.');
    let first = table.get(parts.next()?)?;
    parts.try_fold(first, |value, part| value.get(part))
}

#[cfg(test)]
#[path = "managed_tests.rs"]
mod tests;
