//! Explicit per-run TOML overlays for the configuration file.
//!
//! `horon run --config <file>` layers each file, in the order given, over
//! `config.toml`: tables merge key by key, and any other value in a later file
//! replaces the earlier one. Keys a file omits are inherited. The list lives in
//! this process only, so no other session or process sees it, and every file is
//! read and parsed before the run starts so a bad one names itself.

use super::Config;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

static OVERLAYS: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(Default::default);

impl Config {
    /// Record the overlays for this process after checking that each one parses.
    pub fn set_run_overlays(paths: &[PathBuf]) -> anyhow::Result<()> {
        if paths.is_empty() {
            let mut guard = OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.is_empty() {
                return Ok(());
            }
            guard.clear();
            drop(guard);
            Self::invalidate_cache();
            return Ok(());
        }
        let mut tables = Vec::with_capacity(paths.len());
        for path in paths {
            match read_table(path).and_then(|table| known_settings_only(path, table)) {
                Ok(table) => tables.push(table),
                Err(error) => {
                    clear_overlays_if_set();
                    return Err(error);
                }
            }
        }
        let validated = match Self::path() {
            Some(path) => match merge_and_parse(&path, tables) {
                Ok(config) => Some(config),
                Err(error) => {
                    clear_overlays_if_set();
                    return Err(error);
                }
            },
            None => None,
        };
        *OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner) = paths.to_vec();
        if let Some(mut config) = validated {
            config.apply_env_overrides();
            publish_loaded_config(config);
        } else {
            Self::invalidate_cache();
        }
        Ok(())
    }
}

fn clear_overlays_if_set() {
    let mut guard = OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner);
    if !guard.is_empty() {
        guard.clear();
        drop(guard);
        Config::invalidate_cache();
    }
}

fn publish_loaded_config(config: Config) {
    let published = super::super::leak_config(config);
    let mut cache = super::super::CONFIG_CACHE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    cache.config = published;
    cache.fingerprint = super::super::ConfigCacheFingerprint::current();
    cache.last_checked = std::time::Instant::now();
    cache.force_reload = false;
    drop(cache);
    super::super::notify_config_reloaded();
    super::super::populate_context_limits_from_config_ref(published);
}

pub(super) fn active() -> bool {
    !OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
}

impl Config {
    /// Validate an edited base document with the same active overlays the
    /// running process will load. Keep parse snippets out of caller errors.
    pub(crate) fn validate_memory_config_edit(base: &str) -> anyhow::Result<()> {
        let mut table = base
            .parse::<toml::Table>()
            .map_err(|_| anyhow::anyhow!("Invalid TOML; no setting saved"))?;
        for (_, overlay) in Self::settings_overlay_layers()
            .map_err(|_| anyhow::anyhow!("An active run config could not be read; no setting saved"))?
        {
            merge(&mut table, overlay);
        }
        let invalid = || anyhow::anyhow!("Invalid configuration after applying run overlays; no setting saved");
        let config: Config = toml::Value::Table(table).try_into().map_err(|_| invalid())?;
        validate_merged_config(config).map(|_| ()).map_err(|_| invalid())
    }

    pub(crate) fn settings_overlay_layers() -> anyhow::Result<Vec<(PathBuf, toml::Table)>> {
        let paths = OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner).clone();
        paths
            .into_iter()
            .map(|path| {
                let table = read_table(&path)?;
                Ok((path, table))
            })
            .collect()
    }
}

/// A misspelled key or access value in a file written for one run would
/// otherwise leave that run on the setting it meant to change.
fn known_settings_only(path: &Path, table: toml::Table) -> anyhow::Result<toml::Table> {
    let document = toml::Value::Table(table);
    let mut unknown = super::collect_unknown_config_keys(&document).map_err(|_| {
        anyhow::anyhow!(
            "Invalid setting in config overlay {}. Check the value types and allowed choices.",
            path.display()
        )
    })?;
    unknown.extend(super::tool_surface::unknown_access_values(&document));
    if !unknown.is_empty() {
        anyhow::bail!(
            "Unknown setting(s) in config overlay {}: {}",
            path.display(),
            unknown.join(", ")
        );
    }
    match document {
        toml::Value::Table(table) => Ok(table),
        _ => anyhow::bail!("Config overlay {} must be a TOML table", path.display()),
    }
}

/// The parser's Display includes the source line, which can contain credentials.
/// Its message can also quote a rejected value. Keep the location for repair.
pub(super) fn parse_error(kind: &str, path: &Path, text: &str, error: toml::de::Error) -> anyhow::Error {
    let location = error
        .span()
        .and_then(|span| text.get(..span.start))
        .map_or_else(String::new, |prefix| {
            let line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
            let column = prefix.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
            format!(" at line {line}, column {column}")
        });
    anyhow::anyhow!(
        "Failed to parse config {kind} {}{location}. Check the TOML syntax and value types.",
        path.display()
    )
}

fn read_table(path: &Path) -> anyhow::Result<toml::Table> {
    let text = crate::restricted_paths::read_regular_file(path)
        .map_err(|error| anyhow::anyhow!("Failed to read config overlay {}: {error}", path.display()))?;
    text.parse::<toml::Table>()
        .map_err(|error| parse_error("overlay", path, &text, error))
}

/// Merge `top` into `base`: tables merge key by key, any other value replaces.
pub(super) fn merge(base: &mut toml::Table, top: toml::Table) {
    for (key, value) in top {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base)), toml::Value::Table(top)) => merge(base, top),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

fn read_base_table(path: &Path) -> anyhow::Result<toml::Table> {
    if path.exists() {
        let text = crate::restricted_paths::read_regular_file(path)
            .map_err(|error| anyhow::anyhow!("Failed to read config file {}: {error}", path.display()))?;
        text.parse::<toml::Table>()
            .map_err(|error| parse_error("file", path, &text, error))
    } else {
        Ok(toml::Table::new())
    }
}

fn validate_merged_config(config: Config) -> anyhow::Result<Config> {
    config
        .prewalk
        .validate()
        .map_err(|error| anyhow::anyhow!("Invalid [prewalk] section after applying the run overlays: {error}"))?;
    Ok(config)
}

fn merge_and_parse(path: &Path, tables: impl IntoIterator<Item = toml::Table>) -> anyhow::Result<Config> {
    let mut table = read_base_table(path)?;
    for overlay_table in tables {
        merge(&mut table, overlay_table);
    }
    let config: Config = toml::Value::Table(table).try_into().map_err(|_| {
        anyhow::anyhow!(
            "Invalid configuration after applying the run overlays to {}. Check the value types and allowed choices.",
            path.display()
        )
    })?;
    validate_merged_config(config)
}

fn read_merged_table_from_active_overlays(path: &Path) -> anyhow::Result<toml::Table> {
    let mut table = read_base_table(path)?;
    let guard = OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner);
    for overlay in guard.iter() {
        merge(&mut table, read_table(overlay)?);
    }
    Ok(table)
}

/// The config file (when it exists) with every active overlay applied, without
/// retaining or cloning the intermediate TOML document.
pub(super) fn load_config(path: &Path) -> anyhow::Result<Config> {
    let table = read_merged_table_from_active_overlays(path)?;
    let config: Config = toml::Value::Table(table).try_into().map_err(|_| {
        anyhow::anyhow!(
            "Invalid configuration after applying the run overlays to {}. Check the value types and allowed choices.",
            path.display()
        )
    })?;
    validate_merged_config(config)
}

/// The config file (when it exists) with every overlay applied, parsed as a
/// whole, with the document that produced it.
pub(super) fn load(path: &Path) -> anyhow::Result<(Config, toml::Value)> {
    let document = toml::Value::Table(read_merged_table_from_active_overlays(path)?);
    let config: Config = document.clone().try_into().map_err(|_| {
        anyhow::anyhow!(
            "Invalid configuration after applying the run overlays to {}. Check the value types and allowed choices.",
            path.display()
        )
    })?;
    Ok((validate_merged_config(config)?, document))
}

#[cfg(test)]
mod fifo_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn config_overlay_git_bank_and_token_file_refuse_fifos_without_blocking() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fifo = dir.path().join("pipe.toml");
        if !Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success() && fifo.exists())
        {
            return;
        }

        let overlay_err = read_table(&fifo).expect_err("FIFO overlay must fail");
        assert!(
            overlay_err.to_string().contains("not a regular file"),
            "unexpected overlay error: {overlay_err}"
        );

        let token_err = crate::memory::export::control_plane::Secret::resolve(None, Some(&fifo))
            .expect_err("FIFO token file must fail");
        assert!(
            format!("{token_err:#}").contains("not a regular file"),
            "unexpected token error: {token_err:#}"
        );

        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("create .git");
        let git_config = repo.join(".git").join("config");
        assert!(
            Command::new("mkfifo")
                .arg(&git_config)
                .status()
                .is_ok_and(|s| s.success() && git_config.exists())
        );
        assert_eq!(crate::memory_backends::bank::git_remote_project_key(&repo), None);
    }
}
