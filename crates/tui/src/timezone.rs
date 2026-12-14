//! Timezone detection, settings display/validation, and `/timezone` picker
//! support for `horon-tui`.
//!
//! Aligns with the `auto` (device-detected) + explicit override model:
//! - Default is `"auto"`, which detects the host OS timezone via
//!   `horon_agent_sdk::system_timezone` (fallback `UTC`).
//! - Any explicit IANA timezone (e.g. `Asia/Seoul`, `America/New_York`) always
//!   overrides OS detection.
//! - `/settings` shows both the resolved timezone/offset and its source
//!   (`device` vs `user · <layer>`), matching the `language` setting layout.

use std::collections::HashSet;

use horon_agent_tool_types::{
    Language, ParseTimezoneError, Timezone, TimezoneSetting, active_timezone_setting, detect_system_timezone,
    register_os_timezone_detector, set_active_timezone_setting,
};
use time::OffsetDateTime;

use crate::i18n::{self, UiKey};
use crate::overlays::picker::Row;
use crate::settings::{Provenance, Settings};

/// Common IANA timezones pinned near the top of `/timezone` ahead of the full
/// alphabetical IANA database so operators reach major zones in one keystroke.
pub(crate) const COMMON_ZONES: &[&str] = &[
    "UTC",
    "Asia/Seoul",
    "Asia/Tokyo",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Kolkata",
    "Europe/London",
    "Europe/Berlin",
    "Europe/Paris",
    "America/New_York",
    "America/Chicago",
    "America/Denver",
    "America/Los_Angeles",
    "America/Sao_Paulo",
    "Australia/Sydney",
    "Pacific/Auckland",
];

/// Register the host OS timezone detector once through the SDK re-export.
pub fn init_os_detector() {
    register_os_timezone_detector(horon_agent_sdk::system_timezone);
}

/// Detect the host OS/device timezone (fallback `UTC`).
pub fn detected_timezone() -> Timezone {
    init_os_detector();
    detect_system_timezone()
}

/// Synchronize the process-active timezone setting from resolved TUI settings.
pub fn sync_from_settings(settings: &Settings) -> TimezoneSetting {
    init_os_detector();
    let parsed = match settings.text("timezone").map(TimezoneSetting::parse_strict) {
        Some(Ok(setting)) => setting,
        Some(Err(_)) | None => TimezoneSetting::Auto,
    };
    set_active_timezone_setting(Some(parsed));
    parsed
}

/// Validate a typed timezone value using [`ParseTimezoneError`].
pub fn parse_setting_input(raw: &str) -> Result<TimezoneSetting, ParseTimezoneError> {
    TimezoneSetting::parse_strict(raw)
}

/// Format a timezone with its current UTC offset (`"Asia/Seoul · UTC+09:00"`).
pub fn label_at(tz: Timezone, utc: OffsetDateTime) -> String {
    format!("{} · UTC{}", tz.as_str(), Timezone::format_offset(tz.offset_at(utc)))
}

/// Format the display value for the `timezone` row in `/settings` at `utc`:
/// - `"auto"` -> `"auto (Asia/Seoul · UTC+09:00)"`
/// - explicit -> `"America/New_York · UTC-04:00"`
pub fn format_setting_value_at(raw: &str, detected: Timezone, utc: OffsetDateTime) -> String {
    match TimezoneSetting::parse_strict(raw) {
        Ok(TimezoneSetting::Auto) => format!("auto ({})", label_at(detected, utc)),
        Ok(TimezoneSetting::Explicit(tz)) => label_at(tz, utc),
        Err(_) => raw.to_string(),
    }
}

/// Format the display value for the `timezone` row in `/settings` using the
/// current clock and detected host timezone.
pub fn format_setting_value(raw: &str) -> String {
    format_setting_value_at(raw, detected_timezone(), OffsetDateTime::now_utc())
}

/// Format the localized source badge for the `timezone` row in `/settings`,
/// clearly distinguishing device-detected (`기기 감지` / `device`) from
/// user-specified (`직접 지정` / `user`) values alongside the config layer,
/// matching [`i18n::format_language_source`].
pub fn format_setting_source_in(lang: Language, raw: &str, provenance: &Provenance) -> String {
    let is_auto = matches!(TimezoneSetting::parse_strict(raw), Ok(TimezoneSetting::Auto));
    if is_auto {
        let device = i18n::ui(lang, UiKey::SourceDevice);
        match provenance {
            Provenance::Default => device.to_string(),
            other => format!("{device} · {}", i18n::format_provenance(lang, other)),
        }
    } else {
        let user = i18n::ui(lang, UiKey::SourceUser);
        format!("{user} · {}", i18n::format_provenance(lang, provenance))
    }
}

/// Format the English source badge for the `timezone` row in `/settings`.
pub fn format_setting_source(raw: &str, provenance: &Provenance) -> String {
    format_setting_source_in(Language::En, raw, provenance)
}

/// Build the searchable `/timezone` picker rows (`auto` first, then common
/// zones, then all remaining IANA zones alphabetically) localized in `lang`,
/// returning the initial cursor position matching the currently active setting.
pub(crate) fn picker_rows_in(lang: Language) -> (Vec<Row>, usize) {
    let current = active_timezone_setting();
    let detected = detected_timezone();
    let now = OffsetDateTime::now_utc();
    let mut rows = Vec::with_capacity(600);

    let device_badge = i18n::ui(lang, UiKey::SourceDevice);
    let auto_detail = format!("{device_badge} ({})", label_at(detected, now));
    rows.push(
        Row::new("auto", "auto")
            .with_detail(auto_detail)
            .marked(current.is_auto())
            .with_preview(vec![
                format!("Follow device timezone: {}", label_at(detected, now)),
                format!("Source: {device_badge} (falls back to UTC if unavailable)"),
            ]),
    );

    let mut seen: HashSet<&'static str> = HashSet::with_capacity(620);
    let mut push_zone = |name: &'static str| {
        if !seen.insert(name) {
            return;
        }
        let Ok(tz) = Timezone::parse_strict(name) else {
            return;
        };
        let offset = Timezone::format_offset(tz.offset_at(now));
        let marked = current == TimezoneSetting::Explicit(tz);
        let local = now.to_offset(tz.offset_at(now));
        rows.push(
            Row::new(tz.as_str(), tz.as_str())
                .with_detail(format!("UTC{offset}"))
                .marked(marked)
                .with_preview(vec![
                    format!("IANA timezone: {} (UTC{offset})", tz.as_str()),
                    format!(
                        "Current local time: {} {:02}:{:02}",
                        local.date(),
                        local.hour(),
                        local.minute()
                    ),
                ]),
        );
    };

    for &zone in COMMON_ZONES {
        push_zone(zone);
    }
    for zone in Timezone::all_names() {
        push_zone(zone);
    }

    let start = rows.iter().position(|row| row.current).unwrap_or(0);
    (rows, start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::layers::FileLayerKind;
    use std::path::PathBuf;

    #[test]
    fn settings_value_and_source_distinguish_device_detected_and_user_configured() {
        let seoul = Timezone::parse_strict("Asia/Seoul").expect("seoul");
        let ny = Timezone::parse_strict("America/New_York").expect("ny");
        let summer = OffsetDateTime::from_unix_timestamp(1_781_541_000).expect("2026-06-15T16:30:00Z");

        assert_eq!(
            format_setting_value_at("auto", seoul, summer),
            "auto (Asia/Seoul · UTC+09:00)"
        );
        assert_eq!(
            format_setting_value_at("america/new_york", seoul, summer),
            "America/New_York · UTC-04:00"
        );
        assert_eq!(format_setting_source("auto", &Provenance::Default), "device");
        assert_eq!(
            format_setting_source_in(Language::Ko, "auto", &Provenance::Default),
            "기기 감지"
        );

        let file_prov = Provenance::File {
            layer: FileLayerKind::Global,
            path: PathBuf::from("/tmp/tui.toml"),
        };
        let user_src = format_setting_source(ny.as_str(), &file_prov);
        assert!(user_src.starts_with("user · "), "{user_src}");
        assert!(user_src.contains("/tmp/tui.toml"), "{user_src}");
        let user_src_ko = format_setting_source_in(Language::Ko, ny.as_str(), &file_prov);
        assert!(user_src_ko.starts_with("직접 지정 · "), "{user_src_ko}");
        assert!(user_src_ko.contains("/tmp/tui.toml"), "{user_src_ko}");
    }

    #[test]
    fn picker_rows_put_auto_first_and_cover_all_iana_zones() {
        let (rows, _) = picker_rows_in(Language::En);
        assert_eq!(rows[0].value, "auto");
        assert!(rows[0].detail.contains("device"), "{}", rows[0].detail);
        assert!(rows.iter().any(|row| row.value == "Asia/Seoul"));
        assert!(rows.iter().any(|row| row.value == "America/New_York"));
        assert!(rows.len() > 550, "expected full IANA list, got {}", rows.len());
    }
}
