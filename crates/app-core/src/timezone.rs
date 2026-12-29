//! Session-scoped timezone state, inheritance for subagents and swarm workers,
//! cache-safe dynamic system-prompt directive, and lock-free `/timezone`
//! runtime command handling.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use crate::i18n::in_language;
use anyhow::{Result, bail};
use horon_agent_time::{OffsetDateTime, Timezone, TimezoneSetting, TimezoneSource};
use serde_json::{Value, json};

static SESSION_TIMEZONES: LazyLock<RwLock<HashMap<String, TimezoneSetting>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Read an explicit per-session timezone override, if one was set.
pub fn session_timezone_override(session_id: &str) -> Option<TimezoneSetting> {
    SESSION_TIMEZONES
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session_id)
        .copied()
}

/// Set or clear a per-session timezone override.
pub fn set_session_timezone_override(session_id: &str, setting: Option<TimezoneSetting>) {
    let mut map = SESSION_TIMEZONES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match setting {
        Some(value) => {
            map.insert(session_id.to_string(), value);
        }
        None => {
            map.remove(session_id);
        }
    }
}

/// Clear any per-session timezone override when a child/session ends.
pub fn clear_session_timezone(session_id: &str) {
    set_session_timezone_override(session_id, None);
}

/// Inherit the parent's per-session timezone override into a spawned child
/// (subagent or swarm worker). When the parent follows the global config, the
/// child inherits the global config automatically.
pub fn inherit_session_timezone(parent_session_id: &str, child_session_id: &str) {
    if let Some(override_setting) = session_timezone_override(parent_session_id) {
        set_session_timezone_override(child_session_id, Some(override_setting));
    }
}

/// Effective [`TimezoneSetting`] for `session_id` (per-session override wins
/// over global config).
pub fn session_timezone_setting(session_id: &str) -> TimezoneSetting {
    session_timezone_override(session_id).unwrap_or_else(|| crate::config::config().timezone_setting())
}

/// Resolved IANA [`Timezone`] and its [`TimezoneSource`] (`Device` vs `User`)
/// for `session_id`.
pub fn effective_session_timezone_with_source(session_id: &str) -> (TimezoneSetting, Timezone, TimezoneSource) {
    let setting = session_timezone_setting(session_id);
    let detected = crate::config::detected_system_timezone();
    let effective = setting.resolve(detected);
    (setting, effective, setting.source())
}

/// Resolved IANA [`Timezone`] for `session_id`.
pub fn effective_session_timezone(session_id: &str) -> Timezone {
    effective_session_timezone_with_source(session_id).1
}

/// Build the cache-safe `# Timezone` turn-context section for `utc`.
///
/// Deliberately omits `HH:MM:SS` wall-clock fields so identical-day tool rounds
/// keep identical turn-context bytes and preserve KV-cache prefix hits, while
/// updating immediately when the timezone changes mid-session or midnight rolls
/// over in the active timezone.
pub fn prompt_directive_at(setting: TimezoneSetting, effective: Timezone, utc: OffsetDateTime) -> String {
    let offset = effective.offset_at(utc);
    let offset_str = Timezone::format_offset(offset);
    let local_date = utc.to_offset(offset).date();
    let weekday = local_date.weekday();
    let tomorrow = local_date
        .next_day()
        .map(|d| d.to_string())
        .unwrap_or_else(|| local_date.to_string());
    let yesterday = local_date
        .previous_day()
        .map(|d| d.to_string())
        .unwrap_or_else(|| local_date.to_string());
    let source_label = setting.source().label();

    format!(
        "# Timezone\n\
         Active timezone: {} ({}, {})\n\
         Today: {} ({}) | Tomorrow: {} | Yesterday: {}\n\
         - Interpret relative dates and local wall-clock times (such as \"today\"/\"오늘\", \"tomorrow\"/\"내일\", \"yesterday\"/\"어제\", and unzoned schedule times) in {} ({}), and present user-facing dates and times in this timezone.\n\
         - Keep stored records, wire timestamps, and explicit UTC/ISO-8601 values in UTC unless converting for display.",
        effective.as_str(),
        offset_str,
        source_label,
        local_date,
        weekday,
        tomorrow,
        yesterday,
        effective.as_str(),
        offset_str,
    )
}

/// Return `true` when an existing `# Session Context` message already carries
/// the exact `Date: YYYY-MM-DD` and `Timezone: <IANA> (<±HH:MM>)` lines for
/// `(effective, utc)`.
pub fn session_context_matches_at(session_context: &str, effective: Timezone, utc: OffsetDateTime) -> bool {
    let offset = effective.offset_at(utc);
    let local_date = utc.to_offset(offset).date();
    let expected_date = format!("Date: {local_date}");
    let expected_tz = format!("Timezone: {} ({})", effective.as_str(), Timezone::format_offset(offset));
    let mut has_date = false;
    let mut has_tz = false;
    for line in session_context.lines() {
        let trimmed = line.trim();
        if trimmed == expected_date {
            has_date = true;
        } else if trimmed == expected_tz {
            has_tz = true;
        }
        if has_date && has_tz {
            return true;
        }
    }
    false
}

/// Build the `# Timezone` directive for `session_id` at the current UTC instant.
pub fn prompt_directive_for_session(session_id: &str) -> String {
    let (setting, effective, _) = effective_session_timezone_with_source(session_id);
    prompt_directive_at(setting, effective, OffsetDateTime::now_utc())
}

fn status_payload(session_id: &str) -> (Value, String) {
    let detected = crate::config::detected_system_timezone();
    let session_override = session_timezone_override(session_id);
    let setting = session_override.unwrap_or_else(|| crate::config::config().timezone_setting());
    let effective = setting.resolve(detected);
    let now_utc = OffsetDateTime::now_utc();
    let offset = Timezone::format_offset(effective.offset_at(now_utc));
    let source = setting.source();
    let display = setting.effective_display(detected);

    let data = json!({
        "setting": setting.as_str(),
        "effective": effective.as_str(),
        "offset": offset,
        "source": source.as_str(),
        "source_label": source.label(),
        "detected": detected.as_str(),
        "display": display,
        "session_override": session_override.map(|s| s.as_str()),
    });

    let lang = crate::i18n::effective_language_for_session(session_id);
    let scope = if session_override.is_some() {
        in_language!(
            lang,
            "this session",
            "이 세션",
            "このセッション",
            "本会话",
            "esta sesión"
        )
    } else {
        in_language!(
            lang,
            "all sessions",
            "모든 세션",
            "すべてのセッション",
            "所有会话",
            "todas las sesiones"
        )
    };
    let message = in_language!(
        lang,
        "Timezone: {display} ({offset}), for {scope}.",
        "시간대: {display} ({offset}), {scope}에 적용됩니다.",
        "タイムゾーン: {display} ({offset})、対象: {scope}。",
        "时区：{display} ({offset})，适用于{scope}。",
        "Zona horaria: {display} ({offset}), para {scope}."
    );
    (data, message)
}

fn parse_timezone_setting(session_id: &str, value: &str) -> Result<TimezoneSetting> {
    TimezoneSetting::parse_strict(value).map_err(|err| {
        let input = err.input();
        let lang = crate::i18n::effective_language_for_session(session_id);
        anyhow::anyhow!(
            "{}",
            in_language!(
                lang,
                "unsupported timezone '{input}': expected auto or a valid IANA timezone name (for example Asia/Seoul, America/New_York, Europe/London, or UTC)",
                "지원하지 않는 시간대 '{input}': auto 또는 유효한 IANA 시간대 이름(예: Asia/Seoul, America/New_York, Europe/London, UTC)을 입력하세요.",
                "未対応のタイムゾーン '{input}': auto または有効な IANA タイムゾーン名（例: Asia/Seoul, America/New_York, Europe/London, UTC）を指定してください。",
                "不支持的时区 '{input}'：请输入 auto 或有效的 IANA 时区名称（例如 Asia/Seoul、America/New_York、Europe/London 或 UTC）。",
                "zona horaria no admitida '{input}': se esperaba auto o un nombre IANA válido (por ejemplo Asia/Seoul, America/New_York, Europe/London o UTC)."
            )
        )
    })
}

/// Lock-free execution handler for [`horon_agent_harness_api::RuntimeCommand::Timezone`]
/// and REPL `/timezone` / `/tz`.
pub fn execute_command(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    match args {
        [] => Ok(status_payload(session_id)),
        [arg] if matches!(arg.trim().to_ascii_lowercase().as_str(), "status" | "show") => {
            Ok(status_payload(session_id))
        }
        [arg] if arg.trim().eq_ignore_ascii_case("reset") => {
            crate::config::Config::set_timezone_setting(TimezoneSetting::Auto)?;
            set_session_timezone_override(session_id, None);
            Ok(status_payload(session_id))
        }
        [verb, value] if verb.trim().eq_ignore_ascii_case("session") => {
            if value.trim().eq_ignore_ascii_case("clear") || value.trim().eq_ignore_ascii_case("default") {
                set_session_timezone_override(session_id, None);
                return Ok(status_payload(session_id));
            }
            let parsed = parse_timezone_setting(session_id, value)?;
            let configured = crate::config::config().timezone_setting();
            crate::config::Managed::current().keep("display.timezone", parsed != configured)?;
            set_session_timezone_override(session_id, Some(parsed));
            Ok(status_payload(session_id))
        }
        [value] => {
            let parsed = parse_timezone_setting(session_id, value)?;
            crate::config::Config::set_timezone_setting(parsed)?;
            set_session_timezone_override(session_id, None);
            Ok(status_payload(session_id))
        }
        _ => {
            let lang = crate::i18n::effective_language_for_session(session_id);
            bail!(
                "{}",
                in_language!(
                    lang,
                    "Usage: /timezone [status|auto|<IANA-timezone>|session <auto|clear|IANA-timezone>|reset]",
                    "사용법: /timezone [status|auto|<IANA-시간대>|session <auto|clear|IANA-시간대>|reset]",
                    "使い方: /timezone [status|auto|<IANA-タイムゾーン>|session <auto|clear|IANA-タイムゾーン>|reset]",
                    "用法：/timezone [status|auto|<IANA-时区>|session <auto|clear|IANA-时区>|reset]",
                    "Uso: /timezone [status|auto|<zona-IANA>|session <auto|clear|zona-IANA>|reset]"
                )
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horon_agent_tool_types::{Language, LanguageSetting};

    struct SessionLangGuard(String);
    impl SessionLangGuard {
        fn set(session_id: &str, lang: Language) -> Self {
            crate::i18n::set_session_language_override(session_id, Some(LanguageSetting::Explicit(lang)));
            Self(session_id.to_string())
        }
    }
    impl Drop for SessionLangGuard {
        fn drop(&mut self) {
            crate::i18n::set_session_language_override(&self.0, None);
        }
    }

    #[test]
    fn command_validates_rejects_invalid_and_updates_session_and_global_state() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let sid = "tz-cmd-test-session";
        let _lang = SessionLangGuard::set(sid, Language::En);
        clear_session_timezone(sid);

        let err = execute_command(sid, &["Mars/Olympus".to_string()]).expect_err("invalid timezone must be rejected");
        assert!(err.to_string().contains("Mars/Olympus"), "{err}");
        assert!(err.to_string().contains("unsupported timezone"), "{err}");

        let usage = execute_command(sid, &["a".to_string(), "b".to_string(), "c".to_string()])
            .expect_err("extra arguments must show usage");
        assert!(usage.to_string().contains("Usage: /timezone"), "{usage}");

        let (data, msg) = execute_command(sid, &["asia/seoul".to_string()]).expect("set global seoul");
        assert_eq!(data["setting"], "Asia/Seoul");
        assert_eq!(data["effective"], "Asia/Seoul");
        assert_eq!(data["source"], "user");
        assert!(msg.contains("Asia/Seoul") && msg.contains("all sessions"), "{msg}");

        let (data, msg) =
            execute_command(sid, &["session".to_string(), "America/New_York".to_string()]).expect("set session ny");
        assert_eq!(data["effective"], "America/New_York");
        assert_eq!(data["session_override"], "America/New_York");
        assert!(msg.contains("this session"), "{msg}");

        // Korean session messages and errors localize independently of host locale.
        let _ko = SessionLangGuard::set(sid, Language::Ko);
        let (_, ko_status) = execute_command(sid, &["status".to_string()]).expect("ko status");
        assert!(
            ko_status.contains("시간대:") && ko_status.contains("이 세션"),
            "{ko_status}"
        );
        let ko_err = execute_command(sid, &["Mars/Olympus".to_string()]).expect_err("ko invalid");
        assert!(
            ko_err.to_string().contains("지원하지 않는 시간대") && ko_err.to_string().contains("Mars/Olympus"),
            "{ko_err}"
        );
        let ko_usage =
            execute_command(sid, &["a".to_string(), "b".to_string(), "c".to_string()]).expect_err("ko usage");
        assert!(ko_usage.to_string().contains("사용법: /timezone"), "{ko_usage}");

        let (data, ko_reset) = execute_command(sid, &["reset".to_string()]).expect("reset auto");
        assert_eq!(data["setting"], "auto");
        assert_eq!(data["source"], "device");
        assert!(data["session_override"].is_null());
        assert!(ko_reset.contains("모든 세션"), "{ko_reset}");

        clear_session_timezone(sid);
    }
}
