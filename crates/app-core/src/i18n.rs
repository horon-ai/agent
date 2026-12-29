//! Session language overrides, parent-to-child inheritance, and the lock-free
//! `/language` runtime command handler.

use anyhow::{Result, bail};
use horon_agent_tool_types::i18n::{AgentTextKey, agent_text, format_language_status};
use horon_agent_tool_types::{Language, LanguageSetting};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

static SESSION_LANGUAGE_OVERRIDES: LazyLock<RwLock<HashMap<String, LanguageSetting>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Fill in the text of `$lang`, as `format!` does. The English text is the one
/// that scripts and the model read, so it is not a translation.
macro_rules! in_language {
    ($lang:expr, $en:literal, $ko:literal, $jp:literal, $zh:literal, $es:literal $(,)?) => {
        match $lang {
            horon_agent_tool_types::Language::En => format!($en),
            horon_agent_tool_types::Language::Ko => format!($ko),
            horon_agent_tool_types::Language::Jp => format!($jp),
            horon_agent_tool_types::Language::Zh => format!($zh),
            horon_agent_tool_types::Language::Es => format!($es),
        }
    };
}
pub(crate) use in_language;

/// Set or clear a per-session language override.
pub fn set_session_language_override(session_id: &str, setting: Option<LanguageSetting>) {
    let mut guard = SESSION_LANGUAGE_OVERRIDES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match setting {
        Some(setting) => {
            guard.insert(session_id.to_string(), setting);
        }
        None => {
            guard.remove(session_id);
        }
    }
}

/// Read the per-session language override for `session_id`, if any.
pub fn session_language_override(session_id: &str) -> Option<LanguageSetting> {
    SESSION_LANGUAGE_OVERRIDES
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session_id)
        .copied()
}

/// Copy any per-session language override from a parent session onto a newly
/// spawned child session (`task` subagent, `swarm` worker, `/fork`, `/side`).
pub fn inherit_session_language(parent_session_id: &str, child_session_id: &str) {
    if let Some(setting) = session_language_override(parent_session_id) {
        set_session_language_override(child_session_id, Some(setting));
    }
}

/// Effective configured setting and whether it came from a per-session override.
pub fn effective_language_setting_for_session(session_id: &str) -> (LanguageSetting, bool) {
    if let Some(override_setting) = session_language_override(session_id) {
        return (override_setting, true);
    }
    let configured = crate::config::config().language_setting();
    // A persona's language answers only where the user left the choice to the
    // device; any explicit setting wins over it.
    if configured.is_auto()
        && let Some(language) = crate::persona_session::applied_language(session_id)
    {
        return (LanguageSetting::Explicit(language), false);
    }
    (configured, false)
}

/// Resolve the effective [`Language`] for `session_id`:
/// 1. Per-session override (if set via `/language session <lang>`).
/// 2. Global config (`config.toml` / `HORON_AGENT_LANGUAGE` / `--language`).
/// 3. With `auto`, the language of the session's persona, if it sets one.
/// 4. Host OS/device locale when configured as `auto` (fallback `en`).
pub fn effective_language_for_session(session_id: &str) -> Language {
    let (setting, _) = effective_language_setting_for_session(session_id);
    setting.resolve(crate::config::detected_system_language())
}

/// Execute `/language` lock-free so language changes take effect immediately
/// even while a turn is running.
pub fn command_language(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let detected = crate::config::detected_system_language();
    let (current_setting, is_session_override) = effective_language_setting_for_session(session_id);
    let current_effective = current_setting.resolve(detected);

    match args {
        [] => Ok(status_reply(current_setting, current_effective, is_session_override)),
        [single] if matches!(single.trim().to_ascii_lowercase().as_str(), "status" | "show") => {
            Ok(status_reply(current_setting, current_effective, is_session_override))
        }
        [single] if single.trim().eq_ignore_ascii_case("reset") => {
            set_session_language_override(session_id, None);
            let global_setting = crate::config::config().language_setting();
            let effective = global_setting.resolve(detected);
            let message =
                agent_text(effective, AgentTextKey::LanguageResetToGlobal).replace("{label}", effective.label());
            let source = if global_setting.is_auto() { "device" } else { "user" };
            Ok((
                json!({
                    "setting": global_setting.as_str(),
                    "effective": effective.as_str(),
                    "source": source,
                    "session_override": false,
                }),
                message,
            ))
        }
        [single] => apply_global(session_id, single, detected),
        [scope, value] if scope.trim().eq_ignore_ascii_case("global") => apply_global(session_id, value, detected),
        [scope, value] if scope.trim().eq_ignore_ascii_case("session") => {
            if value.trim().eq_ignore_ascii_case("reset") {
                set_session_language_override(session_id, None);
                let global_setting = crate::config::config().language_setting();
                let effective = global_setting.resolve(detected);
                let message =
                    agent_text(effective, AgentTextKey::LanguageResetToGlobal).replace("{label}", effective.label());
                let source = if global_setting.is_auto() { "device" } else { "user" };
                return Ok((
                    json!({
                        "setting": global_setting.as_str(),
                        "effective": effective.as_str(),
                        "source": source,
                        "session_override": false,
                    }),
                    message,
                ));
            }
            let setting = LanguageSetting::parse_strict(value).map_err(anyhow::Error::new)?;
            let configured = crate::config::config().language_setting();
            crate::config::Managed::current().keep("display.language", setting != configured)?;
            set_session_language_override(session_id, Some(setting));
            let effective = setting.resolve(detected);
            let (key, source_key, source) = if setting.is_auto() {
                (
                    AgentTextKey::LanguageUpdatedSessionAuto,
                    AgentTextKey::LanguageSourceDevice,
                    "device",
                )
            } else {
                (
                    AgentTextKey::LanguageUpdatedSessionExplicit,
                    AgentTextKey::LanguageSourceSession,
                    "session",
                )
            };
            let message = format_language_status(effective, key, effective, source_key);
            Ok((
                json!({
                    "setting": setting.as_str(),
                    "effective": effective.as_str(),
                    "source": source,
                    "session_override": true,
                }),
                message,
            ))
        }
        _ => bail!("{}", agent_text(current_effective, AgentTextKey::LanguageUsageHint)),
    }
}

fn status_reply(setting: LanguageSetting, effective: Language, is_session_override: bool) -> (Value, String) {
    let (source_key, source) = if setting.is_auto() {
        (AgentTextKey::LanguageSourceDevice, "device")
    } else if is_session_override {
        (AgentTextKey::LanguageSourceSession, "session")
    } else {
        (AgentTextKey::LanguageSourceUser, "user")
    };
    let display = if setting.is_auto() {
        format!("auto -> {}", effective.label())
    } else {
        effective.label().to_string()
    };
    let message = agent_text(effective, AgentTextKey::LanguageCurrentStatus)
        .replace("{label}", &display)
        .replace("{source}", agent_text(effective, source_key));
    (
        json!({
            "setting": setting.as_str(),
            "effective": effective.as_str(),
            "source": source,
            "session_override": is_session_override,
        }),
        message,
    )
}

fn apply_global(session_id: &str, raw: &str, detected: Language) -> Result<(Value, String)> {
    let setting = LanguageSetting::parse_strict(raw).map_err(anyhow::Error::new)?;
    crate::config::Config::set_language_setting(setting)?;
    set_session_language_override(session_id, None);
    let effective = setting.resolve(detected);
    let (key, source_key, source) = if setting.is_auto() {
        (
            AgentTextKey::LanguageUpdatedGlobalAuto,
            AgentTextKey::LanguageSourceDevice,
            "device",
        )
    } else {
        (
            AgentTextKey::LanguageUpdatedGlobalExplicit,
            AgentTextKey::LanguageSourceUser,
            "user",
        )
    };
    let message = format_language_status(effective, key, effective, source_key);
    Ok((
        json!({
            "setting": setting.as_str(),
            "effective": effective.as_str(),
            "source": source,
            "session_override": false,
        }),
        message,
    ))
}

#[cfg(test)]
#[path = "i18n_tests.rs"]
mod tests;
