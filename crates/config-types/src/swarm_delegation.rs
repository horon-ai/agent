//! How readily a top-level session hands work to `task` subagents on its own.

use serde::{Deserialize, Serialize};

/// How readily a top-level session delegates to `task` subagents.
///
/// This setting controls the delegation advice in the request prompt.
/// Tool profiles govern access. Explicit swarm effort has its own directive.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SwarmDelegationMode {
    /// Delegate when the work splits into two or more independent slices, or
    /// when an unfamiliar area would flood the context; do small work inline.
    #[default]
    Auto,
    /// Delegate every substantial multi-file change, test or investigation
    /// once the approach is settled; only tiny edits and direct answers stay
    /// inline.
    Eager,
    /// Omit automatic delegation guidance.
    Off,
}

impl SwarmDelegationMode {
    /// Parse a config or environment value. Unknown values yield `None`.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "eager" => Some(Self::Eager),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// Canonical lowercase spelling, matching the config value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Eager => "eager",
            Self::Off => "off",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SwarmDelegationMode;

    #[derive(serde::Deserialize)]
    struct Agents {
        #[serde(default)]
        swarm_delegation: SwarmDelegationMode,
    }

    #[test]
    fn the_config_value_selects_the_mode_and_defaults_to_auto() {
        let parse = |text: &str| toml::from_str::<Agents>(text).map(|agents| agents.swarm_delegation);
        assert_eq!(parse("").expect("absent key"), SwarmDelegationMode::Auto);
        assert_eq!(
            parse("swarm_delegation = \"eager\"").expect("eager"),
            SwarmDelegationMode::Eager
        );
        assert_eq!(
            parse("swarm_delegation = \"off\"").expect("off"),
            SwarmDelegationMode::Off
        );
        assert!(
            parse("swarm_delegation = \"always\"").is_err(),
            "an unknown mode is refused, not silently defaulted"
        );
    }

    #[test]
    fn the_environment_spelling_is_trimmed_and_case_insensitive() {
        assert_eq!(SwarmDelegationMode::parse(" Eager "), Some(SwarmDelegationMode::Eager));
        assert_eq!(SwarmDelegationMode::parse("OFF"), Some(SwarmDelegationMode::Off));
        assert_eq!(SwarmDelegationMode::parse("sometimes"), None);
        assert_eq!(SwarmDelegationMode::Eager.as_str(), "eager");
    }
}
