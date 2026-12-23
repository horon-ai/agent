//! Writers for `[model_presets.<name>]` and `[agents] model_preset`.
//!
//! Like the other settings writers they patch the file layer and rewrite
//! `config.toml`, so environment overrides are never written back.

use super::{Config, Managed, SessionModelPreset};
use anyhow::{Result, ensure};

const MAX_NAME_LEN: usize = 48;

impl Config {
    /// Persist the preset new sessions start with. `None` clears it.
    pub fn set_default_model_preset(name: Option<&str>) -> Result<()> {
        let managed = Managed::current();
        managed.keep(
            "agents.model_preset",
            name != managed.config.agents.model_preset.as_deref(),
        )?;
        let mut cfg = Self::load_for_update()?;
        cfg.agents.model_preset = name.map(str::to_string);
        cfg.save()
    }

    /// Write `[model_presets.<name>]`, returning whether it replaced one.
    ///
    /// `off` is refused: `/modelpreset default off` uses it to clear the default.
    pub fn save_model_preset(name: &str, preset: SessionModelPreset) -> Result<bool> {
        let mut chars = name.chars();
        let valid = name != "off"
            && name.len() <= MAX_NAME_LEN
            && chars
                .next()
                .is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
            && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'));
        ensure!(
            valid,
            "Invalid model preset name '{name}': use up to {MAX_NAME_LEN} of a-z, 0-9, '-' and '_', starting with a letter or digit ('off' is reserved)"
        );
        Managed::current().keep(&format!("model_presets.{name}"), true)?;
        let mut cfg = Self::load_for_update()?;
        let replaced = cfg.model_presets.insert(name.to_string(), preset).is_some();
        cfg.save()?;
        Ok(replaced)
    }

    /// Remove `[model_presets.<name>]`, and the default when it names it.
    /// Returns whether the preset existed.
    pub fn delete_model_preset(name: &str) -> Result<bool> {
        Managed::current().keep(&format!("model_presets.{name}"), true)?;
        let mut cfg = Self::load_for_update()?;
        if cfg.model_presets.remove(name).is_none() {
            return Ok(false);
        }
        if cfg.agents.model_preset.as_deref() == Some(name) {
            cfg.agents.model_preset = None;
        }
        cfg.save()?;
        Ok(true)
    }
}
