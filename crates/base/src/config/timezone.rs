//! Timezone configuration, host OS detection hook, strict/lenient validation,
//! and process-active timezone synchronization.

use serde::Deserialize;

use super::{Config, Timezone, TimezoneSetting};

/// Register the platform OS timezone detector once so `horon-agent-time`
/// resolves `auto` via native OS APIs (CoreFoundation, `/etc/localtime`,
/// `GetDynamicTimeZoneInformation`).
pub(crate) fn ensure_os_timezone_detector() {
    horon_agent_time::register_os_timezone_detector(horon_agent_platform::system_timezone);
}

/// Detect the host OS/device timezone (and raw OS/`TZ` tag, if any), falling
/// back to [`Timezone::UTC`] when unavailable or unrecognized.
pub fn detected_system_timezone_with_tag() -> (Timezone, Option<String>) {
    ensure_os_timezone_detector();
    horon_agent_time::detect_timezone_from_sources(
        |key| match std::env::var(key) {
            Ok(value) if !value.trim().is_empty() => Some(value),
            Ok(_) | Err(_) => None,
        },
        horon_agent_platform::system_timezone,
    )
}

/// Detect the host OS/device timezone, falling back to [`Timezone::UTC`].
pub fn detected_system_timezone() -> Timezone {
    detected_system_timezone_with_tag().0
}

/// Lenient deserializer for optional top-level `timezone` in `config.toml`:
/// an invalid value yields `None` so unrelated config sections still load.
pub(super) fn deserialize_optional_timezone<'de, D>(deserializer: D) -> Result<Option<TimezoneSetting>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let Some(raw) = Option::<String>::deserialize(deserializer)? else {
        return Ok(None);
    };
    match TimezoneSetting::parse_strict(&raw) {
        Ok(setting) => Ok(Some(setting)),
        Err(_) => Ok(None),
    }
}

/// Sync the process-active timezone setting in `horon-agent-time` so local
/// timestamp formatting (`horon-agent-logging`, `Timestamp::local()`, etc.)
/// immediately follows the active configuration.
pub(super) fn sync_process_timezone(config: &Config) {
    ensure_os_timezone_detector();
    horon_agent_time::set_active_timezone_setting(Some(config.timezone_setting()));
}

/// Validate raw `timezone` and `[display] timezone` entries in a parsed TOML
/// document.
///
/// When `strict` is `true` (`horon config check`), an invalid value returns an
/// error naming the key and reason. When `strict` is `false` (runtime load),
/// invalid values log a warning and fall back cleanly to `auto`.
pub(super) fn validate_document_timezone(
    document: &toml::Value,
    path_display: &str,
    strict: bool,
) -> anyhow::Result<()> {
    let entries = [
        ("timezone", document.get("timezone")),
        (
            "display.timezone",
            document.get("display").and_then(|display| display.get("timezone")),
        ),
    ];
    for (key, maybe_value) in entries {
        let Some(value) = maybe_value else {
            continue;
        };
        let invalid = match value.as_str() {
            Some(raw) => TimezoneSetting::parse_strict(raw).err().map(|err| err.to_string()),
            None => Some(format!(
                "expected a string (\"auto\" or IANA timezone name), found {}",
                value.type_str()
            )),
        };
        if let Some(reason) = invalid {
            if strict {
                anyhow::bail!("Invalid `{key}` in {path_display}: {reason}");
            }
            crate::logging::warn(&format!(
                "Ignoring invalid `{key}` in {path_display} ({reason}); falling back to auto"
            ));
        }
    }
    Ok(())
}

impl Config {
    /// Configured timezone preference (`auto` or an explicit IANA timezone),
    /// preferring `[display] timezone` when explicitly set and falling back to
    /// top-level `timezone` (then `auto`).
    pub fn timezone_setting(&self) -> TimezoneSetting {
        if !self.display.timezone.is_auto() {
            self.display.timezone
        } else {
            self.timezone.unwrap_or(self.display.timezone)
        }
    }

    /// Resolve the effective timezone against a supplied OS-detected timezone.
    pub fn effective_timezone_with(&self, detected: Timezone) -> Timezone {
        self.timezone_setting().resolve(detected)
    }

    /// Effective timezone: explicit configuration always wins, while `auto`
    /// resolves to the host OS/device timezone (fallback `UTC`).
    pub fn effective_timezone(&self) -> Timezone {
        self.effective_timezone_with(detected_system_timezone())
    }

    /// Persist the timezone preference (`auto` or an explicit canonical IANA
    /// timezone) to `config.toml` and sync the process-active timezone.
    pub fn set_timezone_setting(setting: TimezoneSetting) -> anyhow::Result<()> {
        let mut cfg = Self::load_for_update()?;
        cfg.display.timezone = setting;
        cfg.timezone = None;
        cfg.save()?;
        sync_process_timezone(&cfg);
        crate::logging::info(&format!("Saved timezone to config: {}", setting.as_str()));
        Ok(())
    }

    /// Persist an explicit canonical IANA timezone to `config.toml`.
    pub fn set_timezone(tz: Timezone) -> anyhow::Result<()> {
        Self::set_timezone_setting(TimezoneSetting::Explicit(tz))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_timezone_overrides_detected_device_timezone() {
        let detected = Timezone::parse_strict("Asia/Seoul").expect("seoul");
        let ny = Timezone::parse_strict("America/New_York").expect("ny");

        let mut cfg = Config::default();
        assert_eq!(cfg.timezone_setting(), TimezoneSetting::Auto);
        assert_eq!(cfg.effective_timezone_with(detected), detected);

        cfg.display.timezone = TimezoneSetting::Explicit(ny);
        assert_eq!(cfg.effective_timezone_with(detected), ny);

        cfg.display.timezone = TimezoneSetting::Auto;
        assert_eq!(cfg.effective_timezone_with(detected), detected);
    }

    #[test]
    fn top_level_timezone_applies_when_display_timezone_is_auto() {
        let detected = Timezone::parse_strict("UTC").expect("utc");
        let tokyo = Timezone::parse_strict("Asia/Tokyo").expect("tokyo");
        let london = Timezone::parse_strict("Europe/London").expect("london");

        let mut cfg: Config = toml::from_str("timezone = \"asia/tokyo\"\n").expect("top-level timezone");
        assert_eq!(cfg.timezone_setting(), TimezoneSetting::Explicit(tokyo));
        assert_eq!(cfg.effective_timezone_with(detected), tokyo);

        cfg.display.timezone = TimezoneSetting::Explicit(london);
        assert_eq!(cfg.timezone_setting(), TimezoneSetting::Explicit(london));
        assert_eq!(cfg.effective_timezone_with(detected), london);
    }

    #[test]
    fn strict_document_validation_rejects_invalid_timezone_while_runtime_load_degrades() {
        let raw = "[display]\ntimezone = \"Mars/Olympus\"\nemoji = false\n";
        let doc: toml::Value = toml::from_str(raw).expect("toml value");
        let err = validate_document_timezone(&doc, "config.toml", true)
            .expect_err("strict validation must reject invalid timezone");
        assert!(err.to_string().contains("display.timezone"), "{err}");
        assert!(err.to_string().contains("Mars/Olympus"), "{err}");

        validate_document_timezone(&doc, "config.toml", false).expect("non-strict validation warns and degrades");

        let parsed: Config = toml::from_str(raw).expect("lenient config load");
        assert_eq!(parsed.timezone_setting(), TimezoneSetting::Auto);
        assert!(!parsed.display.emoji);
    }
}
