//! Editing `config.toml` in place.
//!
//! A writer holds the file's lock from the read to the replacement, so two
//! commands that save at the same time both keep their change, and the file is
//! replaced in one step. [`ConfigEdit::save`] writes only what changed:
//! comments, keys left to their defaults and the sections [`Config`] does not
//! hold (`[hosting]`, `[harness_api]`) stay as the user wrote them.

use super::Config;
use anyhow::Context;
use std::fs::File;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use toml::{Table, Value};
use toml_edit::{Document, Item, TableLike};

/// `config.toml` under the writers' lock.
pub struct ConfigFile {
    path: PathBuf,
    text: String,
    /// Released on drop; `None` where the file system has no locks.
    _lock: Option<File>,
}

impl ConfigFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file's text, empty when there is no file.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replace the file with `text`.
    ///
    /// # Errors
    /// Names the file when it cannot be written; it then keeps its old content.
    pub fn replace(&self, text: &str) -> anyhow::Result<()> {
        if text != self.text {
            // A symbolic link stays one: the file it points at is replaced.
            let target = if self.path.is_symlink() {
                std::fs::canonicalize(&self.path)
                    .with_context(|| format!("Cannot follow the link {}", self.path.display()))?
            } else {
                self.path.clone()
            };
            crate::memory_backends::bank::write_atomic(&target, text)
                .with_context(|| format!("Failed to write config file {}", self.path.display()))?;
        }
        Config::invalidate_cache();
        Ok(())
    }
}

/// The settings of the file alone, to change and [`save`](Self::save).
pub(crate) struct ConfigEdit {
    file: ConfigFile,
    before: Table,
    config: Config,
}

impl Deref for ConfigEdit {
    type Target = Config;

    fn deref(&self) -> &Config {
        &self.config
    }
}

impl DerefMut for ConfigEdit {
    fn deref_mut(&mut self) -> &mut Config {
        &mut self.config
    }
}

impl ConfigEdit {
    pub(crate) fn save(&self) -> anyhow::Result<()> {
        let mut document = self
            .file
            .text
            .parse::<Document>()
            .with_context(|| format!("Failed to parse config file {}", self.file.path.display()))?;
        apply_changes(document.as_table_mut(), &self.before, &Table::try_from(&self.config)?)?;
        let text = document.to_string();
        Config::parse_file(&self.file.path, &text)?;
        self.file.replace(&text)
    }
}

impl Config {
    /// Open `config.toml` to edit its text. Do not open it again, or call a
    /// setting's writer, before the returned value is dropped.
    ///
    /// # Errors
    /// Names the file when it is there but cannot be read.
    pub fn open_file() -> anyhow::Result<ConfigFile> {
        let path = Self::path().context("No config path")?;
        if let Some(parent) = path.parent() {
            crate::storage::ensure_dir(parent)?;
        }
        let lock = lock(&path)?;
        let text = match crate::restricted_paths::read_regular_file(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("Failed to read config file {}", path.display()));
            }
        };
        Ok(ConfigFile {
            path,
            text,
            _lock: lock,
        })
    }

    /// Load the on-disk config for a read-modify-write operation.
    ///
    /// Unlike [`Self::load`], this never converts a parse error into defaults,
    /// and it skips run overlays and environment overrides so transient process
    /// settings are not written into the file as a side effect of changing one
    /// preference.
    pub(crate) fn load_for_update() -> anyhow::Result<ConfigEdit> {
        let file = Self::open_file()?;
        let config = Self::parse_file(&file.path, &file.text)?;
        Ok(ConfigEdit {
            before: Table::try_from(&config)?,
            config,
            file,
        })
    }
}

/// Wait for the lock the memory settings writer also takes.
fn lock(config: &Path) -> anyhow::Result<Option<File>> {
    let path = config.with_file_name(".memory-config.lock");
    let mut options = horon_agent_platform::fs::no_follow_open_options();
    horon_agent_platform::fs::request_owner_only_mode(&mut options);
    let file = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Cannot open {}", path.display()))?;
    match file.lock() {
        Ok(()) => Ok(Some(file)),
        Err(error) => {
            crate::logging::warn(&format!("Cannot lock {}, saving without it: {error}", path.display()));
            Ok(None)
        }
    }
}

/// Carry every key that differs between `before` and `after` over to `target`.
fn apply_changes(target: &mut dyn TableLike, before: &Table, after: &Table) -> anyhow::Result<()> {
    for key in before.keys().filter(|key| !after.contains_key(key.as_str())) {
        target.remove(key);
    }
    for (key, value) in after {
        let old = before.get(key);
        if old == Some(value) {
            continue;
        }
        if let Value::Table(fields) = value {
            if !target.contains_key(key) {
                let mut table = toml_edit::Table::new();
                // A table that only holds other tables needs no header of its own.
                table.set_implicit(!fields.is_empty());
                target.insert(key, Item::Table(table));
            }
            let nested = target
                .get_mut(key)
                .and_then(Item::as_table_like_mut)
                .with_context(|| format!("`{key}` in config.toml is not a table"))?;
            let unset = Table::new();
            apply_changes(nested, old.and_then(Value::as_table).unwrap_or(&unset), fields)?;
            continue;
        }
        let mut value = edit_value(value);
        match target.get_mut(key) {
            Some(item) => {
                if let Some(old) = item.as_value() {
                    *value.decor_mut() = old.decor().clone();
                }
                *item = Item::Value(value);
            }
            None => {
                target.insert(key, Item::Value(value));
            }
        }
    }
    Ok(())
}

fn edit_value(value: &Value) -> toml_edit::Value {
    match value {
        Value::String(value) => value.as_str().into(),
        Value::Integer(value) => (*value).into(),
        Value::Float(value) => (*value).into(),
        Value::Boolean(value) => (*value).into(),
        Value::Datetime(value) => (*value).into(),
        Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(edit_value(item));
            }
            array.into()
        }
        Value::Table(fields) => {
            let mut table = toml_edit::InlineTable::new();
            for (key, value) in fields {
                table.insert(key.as_str(), edit_value(value));
            }
            table.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LanguageSetting;

    #[test]
    fn a_setting_write_changes_only_its_own_key() {
        let _lock = crate::storage::lock_test_env();
        let previous = std::env::var_os("HORON_HOME");
        let home = tempfile::tempdir().expect("a home");
        crate::env::set_var("HORON_HOME", home.path());
        let path = home.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\n[display]\nlanguage = \"en\" # for now\n\n[hosting]\nallow_shared_children = false\n",
        )
        .expect("the file");

        Config::set_language_setting(LanguageSetting::parse_strict("ko").expect("ko")).expect("saved");
        Config::set_subagent_setting("review", Some("small"), None).expect("saved");
        let saved = std::fs::read_to_string(&path).expect("the file");
        Config::set_subagent_setting("review", None, None).expect("saved");
        let cleared = std::fs::read_to_string(&path).expect("the file");

        match previous {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
        let kept = "# mine\n[display]\nlanguage = \"ko\" # for now\n\n[hosting]\nallow_shared_children = false\n";
        assert!(saved.starts_with(kept), "{saved}");
        assert!(saved.ends_with("[subagents.review]\nmodel = \"small\"\n"), "{saved}");
        assert_eq!(cleared, kept);
    }
}
