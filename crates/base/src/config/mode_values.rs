//! Named settings whose value this version does not know.
//!
//! The loader replaces such a value with the default so that one typo does not
//! cost the rest of the file. Nothing said so, and `config check` answered `ok`.

use horon_agent_config_types::{
    BashInterceptorMode, ForeignRulesMode, IrcExternalPolicy, StorageSyncMode, StreamRuleDelivery, StreamRuleRepeat,
    TurnRecoveryMode, UpdateChannel,
};

/// A setting, whether a value names one of its choices, and the choices.
type Mode = (&'static str, &'static str, fn(&str) -> bool, &'static str);

const MODES: &[Mode] = &[
    (
        "features",
        "update_channel",
        |value| UpdateChannel::parse(value).is_some(),
        "stable or main",
    ),
    (
        "features",
        "turn_recovery",
        |value| TurnRecoveryMode::parse(value).is_some(),
        "off, conservative or aggressive",
    ),
    (
        "features",
        "foreign_rules_mode",
        |value| ForeignRulesMode::parse(value).is_some(),
        "inline or rulebook",
    ),
    (
        "storage",
        "sync",
        |value| StorageSyncMode::parse(value).is_some(),
        "full or fast",
    ),
    (
        "irc",
        "external_policy",
        |value| IrcExternalPolicy::parse(value).is_some(),
        "ask, allow, deny or confirm",
    ),
    (
        "tools",
        "bash_interceptor",
        |value| BashInterceptorMode::parse(value).is_some(),
        "off, nudge or block",
    ),
    (
        "display",
        "reasoning_display",
        |value| matches!(value, "off" | "full" | "current"),
        "off, full or current",
    ),
    (
        "provider",
        "openai_native_compaction_mode",
        |value| one_of(value, &["auto", "explicit", "manual", "off", "none", "false", ""]),
        "auto, explicit or off",
    ),
    (
        "acp",
        "profile",
        |value| one_of(value, &["standard", "extended", "full", ""]),
        "standard, extended or full",
    ),
    (
        "agents",
        "task_effort",
        |value| crate::agent_defs::store::validate_effort(value).is_ok(),
        "none, minimal, low, medium, high, xhigh, max or inherit",
    ),
];

fn one_of(value: &str, names: &[&str]) -> bool {
    names.iter().any(|name| value.trim().eq_ignore_ascii_case(name))
}

/// Each such value in `document`, with what the setting accepts.
pub(super) fn unknown(document: &toml::Value) -> Vec<String> {
    let mut found = Vec::new();
    let mut check = |name: String, value: Option<&toml::Value>, known: fn(&str) -> bool, choices: &str| {
        if let Some(value) = value.and_then(toml::Value::as_str).filter(|value| !known(value)) {
            found.push(format!("{name}: unknown value \"{value}\"; use {choices}"));
        }
    };
    for (table, key, known, choices) in MODES {
        let value = document.get(table).and_then(|table| table.get(key));
        check(format!("{table}.{key}"), value, *known, choices);
    }
    let rules = document.get("stream_rules").and_then(toml::Value::as_array);
    for (index, rule) in rules.into_iter().flatten().enumerate() {
        let name = |key: &str| format!("stream_rules[{index}].{key}");
        check(
            name("repeat"),
            rule.get("repeat"),
            |value| StreamRuleRepeat::parse(value).is_some(),
            "turn, once or after-gap",
        );
        check(
            name("delivery"),
            rule.get("delivery"),
            |value| StreamRuleDelivery::parse(value).is_some(),
            "interrupt or passive",
        );
    }
    found
}

#[cfg(test)]
mod tests {
    /// Every setting here is one the loader reads without complaint.
    #[test]
    fn a_value_nobody_knows_is_named_and_the_shipped_file_is_clean() {
        let shipped: toml::Value = toml::from_str(&crate::config::Config::default_config_file_contents()).unwrap();
        assert_eq!(super::unknown(&shipped), Vec::<String>::new());

        for (table, key, _, choices) in super::MODES {
            let text = format!("[{table}]\n{key} = \"nonsense\"");
            let named = super::unknown(&toml::from_str(&text).unwrap());
            assert_eq!(
                named,
                [format!("{table}.{key}: unknown value \"nonsense\"; use {choices}")]
            );
            toml::from_str::<crate::config::Config>(&text).expect("the loader accepts it");
        }
        let rule = "[[stream_rules]]\nrepeat = \"sometimes\"";
        assert!(super::unknown(&toml::from_str(rule).unwrap())[0].starts_with("stream_rules[0].repeat"));
    }
}
