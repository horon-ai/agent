//! Non-secret memory controls shared by the daemon, CLI and TUI.
//!
//! This is not a generic config editor. No credential, endpoint, external bank
//! mapping or filesystem path can be read or written through this allow-list.

use std::fs::{File, TryLockError};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use toml_edit::{Document, Item, Value};

use crate::config::Config;

#[derive(Debug, Clone, Copy)]
pub enum MemorySettingKind {
    Bool { default: bool },
    Integer { default: i64, min: i64, max: i64 },
}

#[derive(Debug, Clone, Copy)]
pub struct MemorySetting {
    pub key: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub env: &'static str,
    pub kind: MemorySettingKind,
    field_alias: Option<&'static str>,
    read: fn(&Config) -> String,
}

impl MemorySetting {
    pub fn value(self, config: &Config) -> String {
        (self.read)(config)
    }

    pub(crate) fn file_has(self, document: &toml::Value) -> bool {
        let Some((table, field)) = self.key.split_once('.') else {
            return false;
        };
        document.get(table).is_some_and(|table| {
            table.get(field).is_some() || self.field_alias.is_some_and(|alias| table.get(alias).is_some())
        })
    }

    /// Environment parsers use the config loader's limits, not the editor's
    /// bounds: manually-set values above the editor cap still take precedence.
    pub(crate) fn env_supplies(self, value: &str) -> bool {
        match self.kind {
            MemorySettingKind::Bool { .. } => matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on" | "0" | "false" | "no" | "off"
            ),
            MemorySettingKind::Integer { min, .. } => value.trim().parse::<usize>().is_ok_and(|n| n >= min as usize),
        }
    }

    /// Validate the raw value before it is accepted by any write path.
    pub fn validate(self, raw: &str) -> Result<()> {
        self.edit_value(raw).map(|_| ())
    }

    fn edit_value(self, raw: &str) -> Result<Value> {
        let raw = raw.trim();
        match self.kind {
            MemorySettingKind::Bool { .. } => match raw {
                "true" => Ok(Value::from(true)),
                "false" => Ok(Value::from(false)),
                _ => bail!("{} requires true or false", self.key),
            },
            MemorySettingKind::Integer { min, max, .. } => match raw.parse::<i64>() {
                Ok(value) if (min..=max).contains(&value) => Ok(Value::from(value)),
                _ => bail!("{} requires a whole number from {min} to {max}", self.key),
            },
        }
    }
}

macro_rules! setting {
    ($table:ident.$field:ident, $group:literal, $label:literal, $description:literal, $env:literal, $alias:expr, $kind:expr) => {
        MemorySetting {
            key: concat!(stringify!($table), ".", stringify!($field)),
            group: $group,
            label: $label,
            description: $description,
            env: $env,
            kind: $kind,
            field_alias: $alias,
            read: |config| config.$table.$field.to_string(),
        }
    };
}

macro_rules! number {
    ($table:ident.$field:ident, $group:literal, $label:literal, $description:literal, $env:literal, $alias:expr,
     $default:literal, $min:literal, $max:literal) => {
        setting!(
            $table.$field,
            $group,
            $label,
            $description,
            $env,
            $alias,
            MemorySettingKind::Integer {
                default: $default,
                min: $min,
                max: $max
            }
        )
    };
}
macro_rules! toggle {
    ($table:ident.$field:ident, $group:literal, $label:literal, $description:literal, $env:literal, $alias:expr,
     $default:literal) => {
        setting!(
            $table.$field,
            $group,
            $label,
            $description,
            $env,
            $alias,
            MemorySettingKind::Bool { default: $default }
        )
    };
}

pub const MEMORY_SETTINGS: &[MemorySetting] = &[
    MemorySetting {
        read: |cfg| cfg.sharpshooter.effective_interval_minutes().to_string(),
        ..number!(
            sharpshooter.interval_minutes,
            "Sharpshooter",
            "Consolidation interval (min)",
            "Minimum time between consolidation passes.",
            "",
            Some("intervalMinutes"),
            5,
            1,
            1440
        )
    },
    MemorySetting {
        read: |cfg| cfg.sharpshooter.effective_min_prompt_length().to_string(),
        ..number!(
            sharpshooter.min_prompt_length,
            "Sharpshooter",
            "Minimum prompt length",
            "Minimum user-prompt characters before memory extraction.",
            "",
            Some("minPromptLength"),
            16,
            2,
            100000
        )
    },
    number!(
        sharpshooter.injection_token_limit,
        "Sharpshooter",
        "Injection token limit",
        "Approximate token budget for decision files injected into a prompt.",
        "",
        Some("injectionTokenLimit"),
        15000,
        1,
        262144
    ),
    toggle!(
        mnemopi.auto_recall,
        "Mnemopi",
        "Automatic recall",
        "Recall from the selected memory bank on session start.",
        "MNEMOPI_AUTO_RECALL",
        Some("autoRecall"),
        true
    ),
    toggle!(
        mnemopi.auto_retain,
        "Mnemopi",
        "Automatic retention",
        "Retain eligible turns in the selected memory bank.",
        "MNEMOPI_AUTO_RETAIN",
        Some("autoRetain"),
        true
    ),
    number!(
        mnemopi.retain_every_n_turns,
        "Mnemopi",
        "Retain every N turns",
        "Turn interval for automatic retention.",
        "MNEMOPI_RETAIN_EVERY_N_TURNS",
        Some("retainEveryNTurns"),
        4,
        1,
        1000
    ),
    number!(
        mnemopi.recall_limit,
        "Mnemopi",
        "Recall result limit",
        "Maximum number of recalled items.",
        "MNEMOPI_RECALL_LIMIT",
        Some("recallLimit"),
        8,
        1,
        200
    ),
    number!(
        mnemopi.recall_context_turns,
        "Mnemopi",
        "Recall context turns",
        "Recent turns considered when building a recall query.",
        "MNEMOPI_RECALL_CONTEXT_TURNS",
        Some("recallContextTurns"),
        3,
        0,
        100
    ),
    number!(
        mnemopi.recall_max_query_chars,
        "Mnemopi",
        "Recall query characters",
        "Cap on characters used in a recall query.",
        "MNEMOPI_RECALL_MAX_QUERY_CHARS",
        Some("recallMaxQueryChars"),
        4000,
        1,
        50000
    ),
    number!(
        mnemopi.injection_token_limit,
        "Mnemopi",
        "Injection token limit",
        "Approximate prompt budget for recalled memory.",
        "MNEMOPI_INJECTION_TOKEN_LIMIT",
        Some("injectionTokenLimit"),
        5000,
        1,
        262144
    ),
    toggle!(
        mnemopi.no_embeddings,
        "Mnemopi",
        "Disable embeddings",
        "Avoid embedding calls; use the backend's remaining recall signals.",
        "MNEMOPI_NO_EMBEDDINGS",
        Some("noEmbeddings"),
        false
    ),
    number!(
        memories.max_rollout_age_days,
        "Local",
        "Maximum session age (days)",
        "How old a session can be and still qualify for a local summary.",
        "",
        Some("maxRolloutAgeDays"),
        30,
        1,
        3650
    ),
    number!(
        memories.min_rollout_idle_hours,
        "Local",
        "Minimum idle time (hours)",
        "Wait this long before a session can be summarized.",
        "",
        Some("minRolloutIdleHours"),
        12,
        0,
        87600
    ),
    number!(
        memories.max_rollouts_per_startup,
        "Local",
        "Startup session limit",
        "Maximum session rollouts considered per startup.",
        "",
        Some("maxRolloutsPerStartup"),
        64,
        1,
        10000
    ),
    number!(
        memories.max_raw_memories_for_global,
        "Local",
        "Global summary input limit",
        "Maximum raw memories used for the shared local summary.",
        "",
        Some("maxRawMemoriesForGlobal"),
        200,
        1,
        10000
    ),
    number!(
        memories.summary_injection_token_limit,
        "Local",
        "Summary injection tokens",
        "Approximate prompt budget for the local memory summary.",
        "",
        Some("summaryInjectionTokenLimit"),
        5000,
        1,
        262144
    ),
    toggle!(
        hindsight.auto_recall,
        "Hindsight",
        "Automatic remote recall",
        "Recall from the already configured Hindsight service.",
        "HINDSIGHT_AUTO_RECALL",
        Some("autoRecall"),
        true
    ),
    toggle!(
        hindsight.auto_retain,
        "Hindsight",
        "Automatic remote retention",
        "Allow eligible session data to be retained by the configured Hindsight service.",
        "HINDSIGHT_AUTO_RETAIN",
        Some("autoRetain"),
        true
    ),
    number!(
        hindsight.retain_every_n_turns,
        "Hindsight",
        "Retain every N turns",
        "Turn interval for automatic remote retention.",
        "HINDSIGHT_RETAIN_EVERY_N_TURNS",
        Some("retainEveryNTurns"),
        3,
        1,
        1000
    ),
    number!(
        hindsight.recall_max_tokens,
        "Hindsight",
        "Recall token limit",
        "Maximum tokens requested for one recall.",
        "HINDSIGHT_RECALL_MAX_TOKENS",
        Some("recallMaxTokens"),
        1024,
        1,
        262144
    ),
    toggle!(
        hindsight.mental_models_enabled,
        "Hindsight",
        "Mental models",
        "Enable mental-model recall from the configured Hindsight service.",
        "HINDSIGHT_MENTAL_MODELS_ENABLED",
        Some("mentalModelsEnabled"),
        true
    ),
    MemorySetting {
        read: |cfg| cfg.hindsight.effective_mental_model_max_tokens().to_string(),
        ..number!(
            hindsight.mental_model_max_tokens,
            "Hindsight",
            "Mental-model tokens",
            "Maximum token budget for a mental-model query.",
            "",
            Some("mentalModelMaxTokens"),
            2048,
            256,
            8192
        )
    },
    number!(
        agents.memory_consolidation_min_new,
        "Wiki",
        "New entries to consolidate",
        "Minimum new entries before compacting Wiki memory.",
        "",
        None,
        20,
        1,
        10000
    ),
    number!(
        agents.memory_consolidation_summary_bytes,
        "Wiki",
        "Summary bytes",
        "Maximum size of the Wiki consolidation summary.",
        "",
        None,
        4096,
        1,
        1048576
    ),
    toggle!(
        autolearn.enabled,
        "Shared",
        "Autolearn",
        "Expose the learn tool when the selected backend and session policy already permit it.",
        "HORON_AGENT_AUTOLEARN_ENABLED",
        None,
        true
    ),
];

pub fn spec(key: &str) -> Option<&'static MemorySetting> {
    MEMORY_SETTINGS.iter().find(|setting| setting.key == key)
}

/// Save a validated global preference without changing the session's backend.
pub fn save(key: &str, raw: &str) -> Result<()> {
    let setting = spec(key).context("Unknown or non-editable memory setting")?;
    let value = setting.edit_value(raw)?;
    let path = Config::path().context("No daemon config path")?;
    save_at(&path, setting, value)?;
    Config::invalidate_cache();
    Ok(())
}

pub(crate) fn save_backend(kind: Option<crate::config::MemoryBackendKind>) -> Result<()> {
    let path = Config::path().context("No daemon config path")?;
    update_at(&path, |original| {
        let mut doc = original
            .parse::<Document>()
            .map_err(|_| anyhow::anyhow!("Invalid TOML; no setting saved"))?;
        if let Some(kind) = kind {
            let section = doc
                .entry("memory")
                .or_insert_with(|| Item::Table(toml_edit::Table::new()));
            let section = section
                .as_table_like_mut()
                .context("The memory config section is not a table")?;
            replace_leaf(section, "backend", Value::from(kind.as_str()));
        } else if let Some(section) = doc.get_mut("memory").and_then(Item::as_table_like_mut) {
            section.remove("backend");
        }
        Ok(doc.to_string())
    })?;
    Config::invalidate_cache();
    Ok(())
}

fn writer_lock(path: &Path) -> Result<File> {
    use horon_agent_platform::fs as platform;
    let parent = path.parent().context("Missing config parent")?;
    match platform::create_private_dir(parent) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).context("Cannot create config directory"),
    }
    let parent_meta = std::fs::symlink_metadata(parent).context("Cannot inspect the config directory")?;
    platform::verify_private_dir_metadata(&parent_meta).context("Config directory must be owned by this user")?;
    let lock_path = parent.join(".memory-config.lock");
    let mut options = platform::no_follow_open_options();
    platform::request_owner_only_mode(&mut options);
    let lock = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .context("Cannot open the memory settings lock")?;
    platform::verify_private_file(&lock_path, &lock).context("Unsafe memory settings lock file")?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => bail!("Another memory settings save is in progress; retry"),
        Err(TryLockError::Error(error)) => Err(error).context("Cannot lock the memory settings file"),
    }
}

fn save_at(path: &Path, setting: &MemorySetting, value: Value) -> Result<()> {
    update_at(path, |original| patch(original, setting, value))
}

fn update_at(path: &Path, edit: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    let lock = writer_lock(path)?;
    let outcome = edit_locked(path, edit);
    // A concurrently forked child may temporarily share this descriptor. Do
    // not leave a completed transaction locked until that child execs/exits.
    let released = lock.unlock().context("Cannot release memory settings lock");
    outcome.and(released)
}

fn edit_locked(path: &Path, edit: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
        bail!("Refusing to replace a non-regular config.toml");
    }
    let original = match horon_agent_platform::fs::no_follow_open_options().read(true).open(path) {
        Ok(mut file) => {
            if !file.metadata().context("Cannot inspect config.toml")?.is_file() {
                bail!("Refusing to replace a non-regular config.toml");
            }
            let mut text = String::new();
            file.read_to_string(&mut text).context("Cannot read config.toml")?;
            text
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err).context("Cannot read config.toml"),
    };
    validate_base(&original)?;
    let updated = edit(&original)?;
    validate_base(&updated)?;
    Config::validate_memory_config_edit(&updated)?;
    if original != updated {
        crate::memory_backends::bank::write_atomic(path, &updated).context("Cannot replace config.toml")?;
    }
    Ok(())
}

fn validate_base(text: &str) -> Result<()> {
    let config =
        toml::from_str::<Config>(text).map_err(|_| anyhow::anyhow!("Invalid daemon config; no setting saved"))?;
    config
        .prewalk
        .validate()
        .map_err(|_| anyhow::anyhow!("Invalid daemon prewalk config; no setting saved"))
}

fn replace_leaf(section: &mut dyn toml_edit::TableLike, field: &str, mut value: Value) {
    if let Some(item) = section.get_mut(field) {
        if let Some(old) = item.as_value() {
            *value.decor_mut() = old.decor().clone();
        }
        *item = Item::Value(value);
    } else {
        section.insert(field, Item::Value(value));
    }
}

fn patch(original: &str, setting: &MemorySetting, value: Value) -> Result<String> {
    // Don't include TOML parse snippets in replies: they can quote credentials.
    let mut doc = original
        .parse::<Document>()
        .map_err(|_| anyhow::anyhow!("Invalid TOML; no setting saved"))?;
    let (table, field) = setting
        .key
        .split_once('.')
        .context("Invalid memory setting schema key")?;
    let section = doc.entry(table).or_insert_with(|| Item::Table(toml_edit::Table::new()));
    let section = section
        .as_table_like_mut()
        .context("The config section is not a table")?;
    let alias = setting.field_alias.filter(|alias| section.contains_key(alias));
    if alias.is_some() && section.contains_key(field) {
        bail!("Both spellings of the memory setting are present; remove one before editing");
    }
    replace_leaf(section, alias.unwrap_or(field), value);
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_settings_schema_matches_config_defaults_and_rejects_non_settings() {
        let cfg = Config::default();
        let mut keys = std::collections::HashSet::new();
        for setting in MEMORY_SETTINGS {
            assert!(keys.insert(setting.key));
            let default = match setting.kind {
                MemorySettingKind::Bool { default } => default.to_string(),
                MemorySettingKind::Integer { default, .. } => default.to_string(),
            };
            assert_eq!(setting.value(&cfg), default, "{}", setting.key);
            assert!(setting.validate(&default).is_ok());
        }
        assert!(spec("hindsight.api_token").is_none());
        assert!(spec("hindsight.api_url").is_none());
        assert!(spec("memory.protocol_enabled").is_none());
    }

    #[test]
    fn memory_settings_save_preserves_comments_aliases_and_unrelated_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "# keep this header\n[mnemopi]\nrecallLimit = 8 # knob\nno_embeddings = true\n\n[hindsight]\nauto_retain = false\n";
        std::fs::write(&path, original).unwrap();
        let setting = spec("mnemopi.recall_limit").unwrap();
        save_at(&path, setting, setting.edit_value("17").unwrap()).unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert_eq!(updated, original.replace("recallLimit = 8", "recallLimit = 17"));
        assert_eq!(toml::from_str::<Config>(&updated).unwrap().mnemopi.recall_limit, 17);
        assert!(setting.validate("201").is_err());
        assert!(setting.validate("0").is_err());
        assert!(setting.validate("9223372036854775808").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);
    }

    #[test]
    fn memory_settings_refuses_broken_config_without_echoing_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[hindsight]\napi_token = \"secret-sentinel\"\n[mnemopi]\nrecallLimit = [broken]\n";
        std::fs::write(&path, original).unwrap();
        let setting = spec("mnemopi.recall_limit").unwrap();
        let error = save_at(&path, setting, setting.edit_value("12").unwrap()).unwrap_err();
        assert!(!format!("{error:#}").contains("secret-sentinel"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
    #[test]
    fn memory_settings_rejects_another_writer_and_releases_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let lock = writer_lock(&path).unwrap();
        let setting = spec("mnemopi.recall_limit").unwrap();
        let attempt = save_at(&path, setting, setting.edit_value("17").unwrap()).unwrap_err();
        assert!(attempt.to_string().contains("in progress"), "{attempt:#}");
        assert!(!path.exists());
        lock.unlock().unwrap();
        drop(lock);
        save_at(&path, setting, setting.edit_value("17").unwrap()).unwrap();
        assert!(std::fs::read_to_string(path).unwrap().contains("recall_limit = 17"));
    }

    #[test]
    fn memory_settings_rejects_semantically_invalid_base_without_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[prewalk]\nenabled = true\n";
        std::fs::write(&path, original).unwrap();
        let setting = spec("mnemopi.recall_limit").unwrap();
        let error = save_at(&path, setting, setting.edit_value("12").unwrap()).unwrap_err();
        assert!(error.to_string().contains("prewalk"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
