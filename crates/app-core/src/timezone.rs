//! Session-scoped timezone state, inheritance for subagents and swarm workers,
//! cache-safe dynamic system-prompt directive, and lock-free `/timezone`
//! runtime command handling.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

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

    let scope = if session_override.is_some() {
        "session override"
    } else {
        "global"
    };
    let message = format!("Timezone: {} ({}) [{} · {}]", display, offset, source.label(), scope);
    (data, message)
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
            let (data, status) = status_payload(session_id);
            Ok((data, format!("Reset timezone to auto. {status}")))
        }
        [verb, value] if verb.trim().eq_ignore_ascii_case("session") => {
            if value.trim().eq_ignore_ascii_case("clear") || value.trim().eq_ignore_ascii_case("default") {
                set_session_timezone_override(session_id, None);
                let (data, status) = status_payload(session_id);
                return Ok((data, format!("Cleared session timezone override. {status}")));
            }
            let parsed = TimezoneSetting::parse_strict(value).map_err(anyhow::Error::new)?;
            set_session_timezone_override(session_id, Some(parsed));
            let (data, status) = status_payload(session_id);
            Ok((data, format!("Updated session timezone. {status}")))
        }
        [value] => {
            let parsed = TimezoneSetting::parse_strict(value).map_err(anyhow::Error::new)?;
            crate::config::Config::set_timezone_setting(parsed)?;
            set_session_timezone_override(session_id, None);
            let (data, status) = status_payload(session_id);
            Ok((data, format!("Updated timezone. {status}")))
        }
        _ => bail!("Usage: /timezone [status|auto|<IANA-timezone>|session <auto|clear|IANA-timezone>|reset]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_directive_rolls_over_midnight_and_omits_seconds_for_cache_stability() {
        let seoul = Timezone::parse_strict("Asia/Seoul").expect("seoul");
        let ny = Timezone::parse_strict("America/New_York").expect("ny");
        let t1 = "2026-06-15T16:00:01Z"
            .parse::<horon_agent_time::Timestamp>()
            .expect("t1")
            .utc();
        let t2 = "2026-06-15T16:59:59Z"
            .parse::<horon_agent_time::Timestamp>()
            .expect("t2")
            .utc();

        let seoul_t1 = prompt_directive_at(TimezoneSetting::Explicit(seoul), seoul, t1);
        let seoul_t2 = prompt_directive_at(TimezoneSetting::Explicit(seoul), seoul, t2);
        assert_eq!(
            seoul_t1, seoul_t2,
            "same local day must produce byte-identical directive"
        );
        assert!(
            seoul_t1.contains("Active timezone: Asia/Seoul (+09:00, user configured)"),
            "{seoul_t1}"
        );
        assert!(
            seoul_t1.contains("Today: 2026-06-16 (Tuesday) | Tomorrow: 2026-06-17 | Yesterday: 2026-06-15"),
            "{seoul_t1}"
        );

        let ny_t1 = prompt_directive_at(TimezoneSetting::Auto, ny, t1);
        assert!(
            ny_t1.contains("Active timezone: America/New_York (-04:00, device detected)"),
            "{ny_t1}"
        );
        assert!(
            ny_t1.contains("Today: 2026-06-15 (Monday) | Tomorrow: 2026-06-16 | Yesterday: 2026-06-14"),
            "{ny_t1}"
        );
    }

    #[test]
    fn session_override_and_child_inheritance_follow_parent() {
        let parent = "tz-test-parent-inherit";
        let child = "tz-test-child-inherit";
        clear_session_timezone(parent);
        clear_session_timezone(child);

        let tokyo = Timezone::parse_strict("Asia/Tokyo").expect("tokyo");
        set_session_timezone_override(parent, Some(TimezoneSetting::Explicit(tokyo)));
        inherit_session_timezone(parent, child);
        assert_eq!(effective_session_timezone(child), tokyo);

        clear_session_timezone(parent);
        clear_session_timezone(child);
    }

    #[test]
    fn session_context_match_detects_same_day_match_and_rollover_or_offset_drift() {
        let ny = Timezone::parse_strict("America/New_York").expect("ny");
        let winter = "2026-01-15T15:00:00Z"
            .parse::<horon_agent_time::Timestamp>()
            .expect("winter")
            .utc();
        let next_day = "2026-01-16T15:00:00Z"
            .parse::<horon_agent_time::Timestamp>()
            .expect("next_day")
            .utc();
        let summer = "2026-07-15T15:00:00Z"
            .parse::<horon_agent_time::Timestamp>()
            .expect("summer")
            .utc();

        let winter_ctx = "<system-reminder>\n# Session Context\nDate: 2026-01-15\nTime: 10:00:00\nTimezone: America/New_York (-05:00)\n</system-reminder>";
        assert!(session_context_matches_at(winter_ctx, ny, winter));
        assert!(
            !session_context_matches_at(winter_ctx, ny, next_day),
            "midnight date rollover must invalidate match"
        );
        assert!(
            !session_context_matches_at(winter_ctx, ny, summer),
            "DST offset change must invalidate match"
        );

        let offset_only_ctx = "<system-reminder>\n# Session Context\nDate: 2026-01-15\nTime: 10:00:00\nTimezone: -05:00\n</system-reminder>";
        assert!(
            !session_context_matches_at(offset_only_ctx, ny, winter),
            "offset-only session context without IANA zone must emit canonical directive"
        );
    }

    #[test]
    fn command_validates_rejects_invalid_and_updates_session_and_global_state() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let sid = "tz-cmd-test-session";
        clear_session_timezone(sid);

        let err = execute_command(sid, &["Mars/Olympus".to_string()]).expect_err("invalid timezone must be rejected");
        assert!(err.to_string().contains("Mars/Olympus"), "{err}");

        let (data, msg) = execute_command(sid, &["asia/seoul".to_string()]).expect("set global seoul");
        assert_eq!(data["setting"], "Asia/Seoul");
        assert_eq!(data["effective"], "Asia/Seoul");
        assert_eq!(data["source"], "user");
        assert!(msg.contains("Asia/Seoul"), "{msg}");

        let (data, _) =
            execute_command(sid, &["session".to_string(), "America/New_York".to_string()]).expect("set session ny");
        assert_eq!(data["effective"], "America/New_York");
        assert_eq!(data["session_override"], "America/New_York");

        let (data, _) = execute_command(sid, &["reset".to_string()]).expect("reset auto");
        assert_eq!(data["setting"], "auto");
        assert_eq!(data["source"], "device");
        assert!(data["session_override"].is_null());

        clear_session_timezone(sid);
    }
}
