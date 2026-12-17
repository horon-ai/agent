//! `[persona]` section of the config: which persona sessions start with.

use serde::{Deserialize, Serialize};

/// The persona a new session uses when nothing narrower selects one.
///
/// `active` names a built-in persona (`horon`) or one in the global persona
/// store. A project persona is never selected here: it is chosen per session
/// with `project:<id>`, so opening a repository cannot change the persona.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonaConfig {
    /// Persona id; unset means the built-in `horon`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
}

impl PersonaConfig {
    /// True when the section holds nothing worth writing to `config.toml`.
    pub fn is_default(&self) -> bool {
        self.active.is_none()
    }
}
