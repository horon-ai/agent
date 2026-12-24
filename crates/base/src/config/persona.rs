//! Persisting `[persona] active`.

use super::Config;

impl Config {
    /// Persist the persona new sessions start with. `None` removes the key, so
    /// the built-in `horon` applies again.
    ///
    /// The caller validates the id first; this only writes what it is given.
    pub fn set_persona_active(id: Option<&str>) -> anyhow::Result<()> {
        if let Some(id) = id {
            super::Managed::current().persona(id)?;
        }
        let mut cfg = Self::load_for_update()?;
        cfg.persona.active = id.map(str::to_string);
        cfg.save()?;
        crate::logging::info(&format!(
            "Saved persona to config: {}",
            id.unwrap_or(crate::persona::BUILTIN_ID)
        ));
        Ok(())
    }
}
