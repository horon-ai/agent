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

/// Tells one version of the file from the next, and from one that is not there
/// or cannot be reached.
pub(in crate::config) type Stamp = Result<Option<crate::skill::FileStamp>, std::io::ErrorKind>;

pub(in crate::config) fn stamp() -> Stamp {
    crate::skill::FileStamp::capture_if_file(&path()).map_err(|error| error.kind())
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
    // Read from the text once, because that error names the line.
    toml::from_str::<Config>(&text).with_context(|| format!("Cannot read {}", path.display()))?;
    let table = text.parse()?;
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
    let wanted = Value::Table(table.clone());
    let unknown = collect_unknown_config_keys(&wanted)?;
    ensure!(unknown.is_empty(), "unknown: {}", unknown.join(", "));

    // Many settings read a value they do not know as their default. In a user's
    // file that is lenient; here it would drop a policy without a word. A value
    // that comes back as it was written is known, and so is one that makes a
    // difference to one nobody can know.
    let applied = Value::try_from(apply(&Config::default(), table)?)?;
    let mut settings = Vec::new();
    collect_settings(&wanted, &mut Vec::new(), &mut settings);
    for setting in settings {
        let Some(value) = at(&wanted, &setting).filter(|value| Some(*value) != at(&applied, &setting)) else {
            continue;
        };
        let mut other = wanted.clone();
        replace(&mut other, &setting, Value::String("\u{fffd}".to_owned()));
        let same = match other {
            Value::Table(other) => match apply(&Config::default(), &other) {
                Ok(other) => Value::try_from(other)? == applied,
                Err(_) => false,
            },
            _ => false,
        };
        ensure!(
            !same,
            "{} has a value this version does not know: {value}",
            name(&setting)
        );
    }
    Ok(())
}

/// A key of a table, or the place in a list of tables.
#[derive(Clone, Copy)]
enum Step<'a> {
    Key(&'a str),
    Item(usize),
}

/// The paths to every value that is not itself made of settings.
fn collect_settings<'a>(value: &'a Value, path: &mut Vec<Step<'a>>, found: &mut Vec<Vec<Step<'a>>>) {
    match value {
        Value::Table(table) => {
            for (key, value) in table {
                path.push(Step::Key(key));
                collect_settings(value, path, found);
                path.pop();
            }
        }
        Value::Array(items) if items.iter().any(Value::is_table) => {
            for (index, value) in items.iter().enumerate() {
                path.push(Step::Item(index));
                collect_settings(value, path, found);
                path.pop();
            }
        }
        _ => found.push(path.clone()),
    }
}

fn at<'v>(document: &'v Value, path: &[Step<'_>]) -> Option<&'v Value> {
    path.iter().try_fold(document, |value, step| match step {
        Step::Key(key) => value.get(*key),
        Step::Item(index) => value.get(*index),
    })
}

fn replace(document: &mut Value, path: &[Step<'_>], with: Value) {
    let place = path.iter().try_fold(document, |value, step| match step {
        Step::Key(key) => value.get_mut(*key),
        Step::Item(index) => value.get_mut(*index),
    });
    if let Some(place) = place {
        *place = with;
    }
}

fn name(path: &[Step<'_>]) -> String {
    path.iter().fold(String::new(), |name, step| match step {
        Step::Key(key) if name.is_empty() => (*key).to_owned(),
        Step::Key(key) => format!("{name}.{key}"),
        Step::Item(index) => format!("{name}[{index}]"),
    })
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
