use anyhow::Result;
use serde::Serialize;

use crate::config::{Config, LanguageSetting, MemoryBackendKind, TimezoneSetting};
use crate::effective_settings::{EffectiveSource, effective_settings};
use clap::Subcommand;

#[derive(Subcommand, Debug)]
pub(crate) enum ConfigCommand {
    /// Show effective values and the layer behind each, without secrets
    Show {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Validate config.toml with the startup loader; exits 1 on an invalid file
    Check {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Read one allow-listed effective setting by dotted key (e.g. `memory.backend`)
    Get {
        /// Dotted setting key
        key: String,
    },
    /// Persist a supported setting in config.toml (e.g. `memory.backend mnemopi`)
    Set {
        /// Dotted setting key
        key: String,
        /// New value
        value: String,
    },
}

#[derive(Serialize)]
struct Setting {
    key: String,
    value: String,
    source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
}

fn source_name(source: EffectiveSource) -> &'static str {
    match source {
        EffectiveSource::Default => "default",
        EffectiveSource::Cli => "cli",
        EffectiveSource::Env => "env",
        EffectiveSource::File => "file",
    }
}

pub(crate) fn run(command: &ConfigCommand) -> Result<()> {
    match command {
        ConfigCommand::Show { json } => show(*json),
        ConfigCommand::Check { json } => check(*json),
        ConfigCommand::Get { key } => get(key),
        ConfigCommand::Set { key, value } => set(key, value),
    }
}

fn get(key: &str) -> Result<()> {
    Config::check_managed()?;
    Config::load_strict()?;
    let needle = match key.trim() {
        "display.language" => "language",
        "display.timezone" | "tz" => "timezone",
        other => other,
    };
    if let Some(row) = effective_settings().into_iter().find(|row| row.key == needle) {
        println!("{}", row.value);
        return Ok(());
    }
    anyhow::bail!("Unknown or secret effective setting key: '{needle}'");
}

fn set(key: &str, value: &str) -> Result<()> {
    let key = key.trim();
    let value = value.trim();
    crate::config::Managed::current().keep(key, true)?;
    match key {
        "language" | "display.language" => {
            let setting = if value.eq_ignore_ascii_case("default") || value.is_empty() {
                LanguageSetting::Auto
            } else {
                LanguageSetting::parse_strict(value).map_err(anyhow::Error::new)?
            };
            Config::set_language_setting(setting)?;
            println!("language\t{}", setting.as_str());
            Ok(())
        }
        "timezone" | "display.timezone" | "tz" => {
            let setting = if value.eq_ignore_ascii_case("default") || value.is_empty() {
                TimezoneSetting::Auto
            } else {
                TimezoneSetting::parse_strict(value).map_err(anyhow::Error::new)?
            };
            Config::set_timezone_setting(setting)?;
            println!("timezone\t{}", setting.as_str());
            Ok(())
        }
        "memory.backend" => {
            if value.eq_ignore_ascii_case("default") || value.is_empty() {
                Config::set_memory_backend(None)?;
                println!("memory.backend\t(default)");
            } else {
                let kind = MemoryBackendKind::parse(value).ok_or_else(|| {
                    anyhow::anyhow!(
                        "Unknown memory backend '{value}'. Expected one of: off, sharpshooter, mnemopi, local, hindsight, wiki"
                    )
                })?;
                Config::set_memory_backend(Some(kind))?;
                println!("memory.backend\t{}", kind.as_str());
            }
            Ok(())
        }
        key if crate::memory_settings::spec(key).is_some() => {
            crate::memory_settings::save(key, value)?;
            let effective = effective_settings()
                .into_iter()
                .find(|row| row.key == key)
                .ok_or_else(|| anyhow::anyhow!("Saved {key}, but could not read the effective value"))?;
            println!(
                "{key}\tsaved={value}\teffective={}\tsource={}",
                effective.value,
                source_name(effective.source)
            );
            Ok(())
        }
        _ => anyhow::bail!(
            "`config set` does not write '{key}'. It writes language, timezone, memory.backend and memory backend options such as mnemopi.recall_limit; put any other setting in config.toml and run `config check`."
        ),
    }
}

/// The config file, parsed and validated by the strict startup check (including
/// unknown TOML keys and `[provider] default_provider`), with any failure
/// reported as the loader words it (file path, TOML position and key).
fn check(json: bool) -> Result<()> {
    let path = Config::path().map(|path| path.display().to_string());
    let failure = Config::check_strict().err().map(|error| format!("{error:#}"));
    let notes = if failure.is_none() {
        Config::settings_without_effect()?
    } else {
        Vec::new()
    };
    if json {
        let report = serde_json::json!({ "ok": failure.is_none(), "path": path, "error": failure, "notes": notes });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if let Some(error) = &failure {
        println!("invalid");
        eprintln!("{error}");
    } else {
        println!("ok\t{}", path.as_deref().unwrap_or("(no config file)"));
        for note in &notes {
            println!("note\t{note}");
        }
    }
    if failure.is_some() {
        crate::logging::exit(1);
    }
    Ok(())
}

/// The allow-listed effective values with the layer behind each. The list is a
/// fixed table, so provider tables, headers and keys can never appear in it. A
/// config file that does not parse is an error here: the defaults startup would
/// fall back to are not what the file says.
fn show(json: bool) -> Result<()> {
    Config::check_managed()?;
    Config::load_strict()?;
    let settings: Vec<Setting> = effective_settings()
        .into_iter()
        .map(|row| Setting {
            key: row.key,
            value: row.value,
            source: source_name(row.source),
            origin: row.origin,
        })
        .collect();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "settings": settings }))?
        );
    } else {
        for setting in &settings {
            match &setting.origin {
                Some(origin) => println!("{}\t{}\t{}\t{origin}", setting.key, setting.value, setting.source),
                None => println!("{}\t{}\t{}", setting.key, setting.value, setting.source),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Language;

    #[test]
    fn config_cli_set_and_get_language_aliases_auto_and_rejects_invalid() {
        let _guard = crate::storage::lock_test_env();
        let prev_home = std::env::var_os("HORON_HOME");
        let prev_lang = std::env::var_os("HORON_AGENT_LANGUAGE");
        let dir = tempfile::TempDir::new().expect("tempdir");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::env::remove_var("HORON_AGENT_LANGUAGE");
        Config::invalidate_cache();

        set("language", "cn").expect("cn alias persists zh");
        assert_eq!(
            Config::load_strict().expect("reload zh").language_setting(),
            LanguageSetting::Explicit(Language::Zh)
        );
        get("language").expect("get language");
        get("display.language").expect("get display.language");

        set("display.language", "auto").expect("display.language auto");
        assert_eq!(
            Config::load_strict().expect("reload auto").language_setting(),
            LanguageSetting::Auto
        );

        let err = set("language", "fr").expect_err("fr must be rejected");
        assert!(err.to_string().contains("unsupported language"), "{err}");

        match prev_lang {
            Some(prev) => crate::env::set_var("HORON_AGENT_LANGUAGE", prev),
            None => crate::env::remove_var("HORON_AGENT_LANGUAGE"),
        }
        match prev_home {
            Some(prev) => crate::env::set_var("HORON_HOME", prev),
            None => crate::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}
