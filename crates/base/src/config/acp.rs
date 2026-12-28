//! Agent Client Protocol (`[acp]`) adapter configuration.
//!
//! Tracks whether `profile` and `tool_profile` were explicitly set in
//! `config.toml` or by environment overrides so ACP hosts that expect the
//! terminal's full interactive toolset (such as Tern) can inherit `[tools]
//! profile` when the operator has not set an explicit `[acp] tool_profile`.

use serde::{Deserialize, Deserializer, Serialize};

/// Agent Client Protocol adapter configuration.
#[derive(Debug, Clone, Serialize)]
pub struct AcpConfig {
    /// Client compatibility profile: "standard" (default), "extended", or "full".
    pub profile: String,
    /// Tool profile to request when `horon-agent acp` starts a daemon itself.
    pub tool_profile: String,
    /// Answer ACP protocol version 2 to a client that asks for it. Off answers
    /// every client exactly as protocol version 1 does.
    pub protocol_v2: bool,
    /// Whether `profile` was explicitly configured in `config.toml` or via env.
    #[serde(skip)]
    pub profile_explicit: bool,
    /// Whether `tool_profile` was explicitly configured in `config.toml` or via env.
    #[serde(skip)]
    pub tool_profile_explicit: bool,
}

fn acp_protocol_v2_default() -> bool {
    true
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self {
            profile: "standard".to_string(),
            tool_profile: "acp".to_string(),
            protocol_v2: acp_protocol_v2_default(),
            profile_explicit: false,
            tool_profile_explicit: false,
        }
    }
}

#[derive(Deserialize)]
struct RawAcpConfig {
    profile: Option<String>,
    tool_profile: Option<String>,
    protocol_v2: Option<bool>,
}

impl<'de> Deserialize<'de> for AcpConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawAcpConfig::deserialize(deserializer)?;
        let defaults = Self::default();
        Ok(Self {
            profile_explicit: raw.profile.is_some(),
            profile: raw.profile.unwrap_or(defaults.profile),
            tool_profile_explicit: raw.tool_profile.is_some(),
            tool_profile: raw.tool_profile.unwrap_or(defaults.tool_profile),
            protocol_v2: raw.protocol_v2.unwrap_or(defaults.protocol_v2),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_config_distinguishes_omitted_defaults_from_explicit_values() {
        let omitted: AcpConfig = toml::from_str("").expect("empty table");
        assert_eq!(omitted.profile, "standard");
        assert_eq!(omitted.tool_profile, "acp");
        assert!(!omitted.profile_explicit);
        assert!(!omitted.tool_profile_explicit);

        let explicit: AcpConfig = toml::from_str("profile = \"standard\"\ntool_profile = \"acp\"\n").expect("explicit");
        assert!(explicit.profile_explicit);
        assert!(explicit.tool_profile_explicit);
    }
}
