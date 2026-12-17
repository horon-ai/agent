//! `[subagents.<name>]`: the model and reasoning effort of one named `task`
//! subagent.
//!
//! A table here is the operator's choice for that subagent and wins over the
//! `model` and `effort` its definition file carries. The values stay strings:
//! `inherit` pins the parent session's value, `role:<name>` names a provider
//! profile role, and anything else is a model id or an effort level. Callers
//! validate when they apply a value, so one bad entry never makes the rest of
//! `config.toml` unreadable.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Reasoning effort levels a subagent setting may name, weakest first.
pub const SUBAGENT_EFFORT_LEVELS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The value that runs a subagent on its parent session's model or effort.
pub const SUBAGENT_INHERIT: &str = "inherit";

/// Keys one `[subagents.<name>]` table may hold.
pub const SUBAGENT_SETTING_KEYS: &[&str] = &["model", "effort"];

/// Model and reasoning effort for one named subagent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubagentSettings {
    /// Model id, `role:<name>`, or `inherit`. Unset leaves the choice to the
    /// subagent's definition and the defaults below it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort level from [`SUBAGENT_EFFORT_LEVELS`], or `inherit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl SubagentSettings {
    /// Whether the table sets nothing, so it need not be written back.
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.effort.is_none()
    }
}

/// Whether `value` is an effort level a subagent setting may name.
pub fn is_subagent_effort(value: &str) -> bool {
    SUBAGENT_EFFORT_LEVELS.contains(&value)
}

/// Read `[subagents]`, keeping every entry that is a table of settings.
///
/// An entry that is not a table (`[subagents] worker = 5`) or whose values have
/// the wrong type is dropped instead of failing the whole configuration file.
/// `horon-agent config check` reports such entries.
pub fn deserialize_subagents<'de, D>(deserializer: D) -> Result<BTreeMap<String, SubagentSettings>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entry {
        Settings(SubagentSettings),
        Other(serde::de::IgnoredAny),
    }

    let entries = BTreeMap::<String, Entry>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .filter_map(|(name, entry)| match entry {
            Entry::Settings(settings) => Some((name, settings)),
            Entry::Other(_) => None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{SubagentSettings, deserialize_subagents};
    use std::collections::BTreeMap;

    #[test]
    fn subagents_entries_that_are_not_settings_tables_are_dropped() {
        let value = serde_json::json!({
            "worker": {"model": "m", "effort": "high"},
            "plan": {"effort": "high", "colour": "red"},
            "loose": 5,
            "typed": {"model": 7},
        });
        let parsed: BTreeMap<String, SubagentSettings> = deserialize_subagents(value).unwrap();
        assert_eq!(parsed.keys().collect::<Vec<_>>(), ["plan", "worker"]);
        assert_eq!(parsed["worker"].model.as_deref(), Some("m"));
        assert_eq!(parsed["plan"].effort.as_deref(), Some("high"));
    }
}
