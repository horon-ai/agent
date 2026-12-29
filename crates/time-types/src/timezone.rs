//! Canonical IANA timezone selection, OS detection, and process-active offset
//! resolution.
//!
//! Mirrors the `Auto | Explicit` setting model used across `horon-agent` and
//! `horon-tui`: when set to `auto` (the default), the host OS timezone is
//! detected without spawning a subprocess (with `TZ` environment override and
//! `UTC` fallback). Any explicit IANA timezone (such as `Asia/Seoul` or
//! `America/New_York`) always overrides OS detection.

use std::fmt;
use std::str::FromStr;
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

use crate::rfc3339::Precision;
use crate::timestamp::{Calendar, Timestamp};
use crate::tzdb_data::{IANA_ZONES, POSIX_RULES};
use crate::tzif::{LocalTimeResolution, PosixTz, rules_for};

/// Validated canonical IANA timezone identifier (for example `"Asia/Seoul"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Timezone {
    name: &'static str,
    posix_rule: &'static str,
}

impl Default for Timezone {
    fn default() -> Self {
        Self::UTC
    }
}

/// Configured timezone preference: follow the host OS timezone (`auto`, the
/// default) or pin one explicit IANA [`Timezone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TimezoneSetting {
    /// Detect the host OS/device timezone, falling back to `UTC` if unavailable.
    #[default]
    Auto,
    /// User-specified IANA timezone; always overrides OS detection.
    Explicit(Timezone),
}

/// Whether the effective timezone came from host device detection or an
/// explicit user override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimezoneSource {
    Device,
    User,
}

impl TimezoneSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::User => "user",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Device => "device detected",
            Self::User => "user configured",
        }
    }
}

/// Error returned when an input string is not a valid IANA timezone (or `auto`
/// where allowed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseTimezoneError {
    raw: String,
    allows_auto: bool,
}

impl ParseTimezoneError {
    pub fn input(&self) -> &str {
        &self.raw
    }
}

impl fmt::Display for ParseTimezoneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.allows_auto {
            write!(
                f,
                "unsupported timezone '{}': expected auto or a valid IANA timezone name (for example Asia/Seoul, America/New_York, Europe/London, or UTC)",
                self.raw
            )
        } else {
            write!(
                f,
                "unsupported timezone '{}': expected a valid IANA timezone name (for example Asia/Seoul, America/New_York, Europe/London, or UTC)",
                self.raw
            )
        }
    }
}

impl std::error::Error for ParseTimezoneError {}

impl Timezone {
    /// Coordinated Universal Time (`"UTC"`).
    pub const UTC: Self = Self {
        name: "UTC",
        posix_rule: "UTC0",
    };

    /// Parse a canonical IANA timezone name (ASCII case-insensitive).
    ///
    /// Rejects numeric offsets (`"+09:00"`), ambiguous abbreviations (`"PST"`,
    /// `"KST"`), empty strings, and unknown zone names.
    pub fn parse_strict(raw: &str) -> Result<Self, ParseTimezoneError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ParseTimezoneError {
                raw: String::new(),
                allows_auto: false,
            });
        }
        lookup_iana(trimmed).ok_or_else(|| ParseTimezoneError {
            raw: trimmed.to_string(),
            allows_auto: false,
        })
    }

    /// Normalize a raw OS or `TZ` timezone tag (such as `":Asia/Seoul"`,
    /// `"/usr/share/zoneinfo/America/New_York"`, or `"Asia/Seoul"`).
    pub fn from_os_tag(raw: &str) -> Option<Self> {
        let mut candidate = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
        if let Some(stripped) = candidate.strip_prefix(':') {
            candidate = stripped.trim();
        }
        if let Some((_, rest)) = candidate.rsplit_once("zoneinfo/") {
            candidate = rest
                .trim_start_matches("posix/")
                .trim_start_matches("right/")
                .trim_matches('/');
        }
        if candidate.is_empty() || candidate.eq_ignore_ascii_case("localtime") {
            return None;
        }
        lookup_iana(candidate)
    }

    /// The zone a POSIX rule in `TZ` describes, such as `"KST-9"`: the plain
    /// offset zone when the rule never changes, else a zone with an equivalent rule.
    fn from_posix_rule(raw: &str) -> Option<Self> {
        let rule = PosixTz::parse(raw)?;
        match rule.fixed_offset() {
            Some(0) => return Some(Self::UTC),
            // `Etc/GMT` names count westwards, as the rule itself does.
            Some(offset) if offset % 3600 == 0 => {
                if let Some(zone) = lookup_iana(&format!("Etc/GMT{:+}", -offset / 3600)) {
                    return Some(zone);
                }
            }
            _ => {}
        }
        IANA_ZONES.iter().find_map(|&(name, rule_idx)| {
            let posix_rule = POSIX_RULES[usize::from(rule_idx)];
            (posix_rule == raw || PosixTz::parse(posix_rule) == Some(rule)).then_some(Self { name, posix_rule })
        })
    }

    /// Canonical IANA name (for example `"Asia/Seoul"`).
    pub const fn as_str(self) -> &'static str {
        self.name
    }

    /// Iterator over every supported canonical IANA timezone name.
    pub fn all_names() -> impl Iterator<Item = &'static str> {
        IANA_ZONES.iter().map(|&(name, _)| name)
    }

    /// UTC offset in force at `utc`, honoring historical TZif transitions and
    /// Daylight Saving Time rules.
    pub fn offset_at(self, utc: OffsetDateTime) -> UtcOffset {
        let rules = rules_for(self.name, self.posix_rule);
        let secs = rules.offset_at_unix(utc.unix_timestamp());
        UtcOffset::from_whole_seconds(secs).unwrap_or(UtcOffset::UTC)
    }

    /// Convert `ts` to an [`OffsetDateTime`] in this timezone.
    pub fn to_local(self, ts: Timestamp) -> OffsetDateTime {
        let utc = ts.utc();
        utc.to_offset(self.offset_at(utc))
    }

    /// Decompose `ts` into calendar fields and the offset applied at `ts`,
    /// preserving leap-second `:60` representation on its own date.
    pub fn calendar_of(self, ts: Timestamp) -> (Calendar, UtcOffset) {
        let stored = ts.stored_utc();
        let offset = self.offset_at(stored);
        let at = stored.checked_to_offset(offset).unwrap_or(stored);
        (Calendar::of(at, ts.timestamp_subsec_nanos()), offset)
    }

    /// Resolve a wall-clock local datetime (without offset) in this timezone.
    pub fn resolve_local(self, local: PrimitiveDateTime) -> LocalTimeResolution {
        let rules = rules_for(self.name, self.posix_rule);
        rules.resolve_local(local)
    }

    /// Format a [`UtcOffset`] as `±HH:MM` (or `±HH:MM:SS` if sub-minute).
    pub fn format_offset(offset: UtcOffset) -> String {
        let seconds = offset.whole_seconds();
        let sign = if seconds < 0 { '-' } else { '+' };
        let magnitude = seconds.unsigned_abs();
        let (hour, min, sec) = (magnitude / 3600, (magnitude / 60) % 60, magnitude % 60);
        if sec == 0 {
            format!("{sign}{hour:02}:{min:02}")
        } else {
            format!("{sign}{hour:02}:{min:02}:{sec:02}")
        }
    }

    /// Combined label with current offset at `utc` (e.g. `"Asia/Seoul (+09:00)"`).
    pub fn label_at(self, utc: OffsetDateTime) -> String {
        format!("{} ({})", self.name, Self::format_offset(self.offset_at(utc)))
    }

    /// Format `ts` as RFC 3339 in this timezone (e.g. `"2026-12-14T20:30:00+09:00"`).
    pub fn format_rfc3339(self, ts: Timestamp, precision: Precision) -> String {
        let (cal, offset) = self.calendar_of(ts);
        let frac = format_fraction(cal.nanosecond, precision);
        format!(
            "{}T{:02}:{:02}:{:02}{frac}{}",
            cal.date(),
            cal.hour,
            cal.minute,
            cal.second,
            Self::format_offset(offset),
        )
    }

    /// Format `ts` for human display (`"2026-12-14 20:30:00 +09:00 (Asia/Seoul)"`).
    pub fn format_wall_clock(self, ts: Timestamp) -> String {
        let (cal, offset) = self.calendar_of(ts);
        format!(
            "{} {:02}:{:02}:{:02} {} ({})",
            cal.date(),
            cal.hour,
            cal.minute,
            cal.second,
            Self::format_offset(offset),
            self.name,
        )
    }
}

fn format_fraction(nanos: u32, precision: Precision) -> String {
    let subsec = nanos % 1_000_000_000;
    let digits = match precision {
        Precision::Seconds => 0,
        Precision::Millis => 3,
        Precision::Nanos => 9,
        Precision::Auto => {
            if subsec == 0 {
                0
            } else if subsec.is_multiple_of(1_000_000) {
                3
            } else if subsec.is_multiple_of(1_000) {
                6
            } else {
                9
            }
        }
    };
    match digits {
        0 => String::new(),
        3 => format!(".{:03}", subsec / 1_000_000),
        6 => format!(".{:06}", subsec / 1_000),
        _ => format!(".{subsec:09}"),
    }
}

impl TimezoneSetting {
    /// Parse `"auto"` or any valid IANA timezone name.
    pub fn parse_strict(raw: &str) -> Result<Self, ParseTimezoneError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        Timezone::parse_strict(trimmed)
            .map(Self::Explicit)
            .map_err(|_| ParseTimezoneError {
                raw: trimmed.to_string(),
                allows_auto: true,
            })
    }

    /// Canonical persisted value (`"auto"` or the canonical IANA timezone name).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Explicit(tz) => tz.as_str(),
        }
    }

    /// Whether this setting delegates to host OS timezone detection.
    pub const fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    /// Source classification for settings UI and commands.
    pub const fn source(self) -> TimezoneSource {
        match self {
            Self::Auto => TimezoneSource::Device,
            Self::Explicit(_) => TimezoneSource::User,
        }
    }

    /// Resolve against a detected host OS [`Timezone`]. Explicit user selection
    /// always overrides OS detection.
    pub const fn resolve(self, detected: Timezone) -> Timezone {
        match self {
            Self::Auto => detected,
            Self::Explicit(tz) => tz,
        }
    }

    /// Display string matching `LanguageSetting::effective_display`:
    /// `"auto (Asia/Seoul)"` when device-detected, or `"America/New_York"` when
    /// explicitly configured.
    pub fn effective_display(self, detected: Timezone) -> String {
        match self {
            Self::Auto => format!("auto ({})", detected.as_str()),
            Self::Explicit(tz) => tz.as_str().to_string(),
        }
    }
}

fn lookup_iana(query: &str) -> Option<Timezone> {
    if !query.is_ascii() {
        return None;
    }
    let Ok(idx) = IANA_ZONES.binary_search_by(|&(name, _)| cmp_ascii_case_insensitive(name, query)) else {
        return None;
    };
    let (name, rule_idx) = IANA_ZONES[idx];
    let posix_rule = POSIX_RULES.get(usize::from(rule_idx)).copied().unwrap_or("UTC0");
    Some(Timezone { name, posix_rule })
}

fn cmp_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Detect the effective host [`Timezone`] and raw OS/env tag.
///
/// Precedence:
/// 1. `TZ` environment variable (a known IANA timezone or a POSIX rule).
/// 2. `os_native_tz()` (macOS CoreFoundation, Linux `/etc/localtime` /
///    `/etc/timezone` / `/etc/sysconfig/clock`, Windows `GetDynamicTimeZoneInformation`).
/// 3. Fallback: `(Timezone::UTC, None)`.
pub fn detect_timezone_from_sources(
    env: impl Fn(&str) -> Option<String>,
    os_native_tz: impl FnOnce() -> Option<String>,
) -> (Timezone, Option<String>) {
    if let Some(raw) = env("TZ") {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && let Some(tz) = Timezone::from_os_tag(trimmed).or_else(|| Timezone::from_posix_rule(trimmed))
        {
            return (tz, Some(trimmed.to_string()));
        }
    }
    if let Some(raw) = os_native_tz() {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && let Some(tz) = Timezone::from_os_tag(trimmed)
        {
            return (tz, Some(trimmed.to_string()));
        }
    }
    (Timezone::UTC, None)
}

type OsTimezoneDetector = fn() -> Option<String>;

static OS_TIMEZONE_DETECTOR: OnceLock<OsTimezoneDetector> = OnceLock::new();
static ACTIVE_TIMEZONE_SETTING: OnceLock<RwLock<Option<TimezoneSetting>>> = OnceLock::new();

fn active_setting_lock() -> &'static RwLock<Option<TimezoneSetting>> {
    ACTIVE_TIMEZONE_SETTING.get_or_init(|| RwLock::new(None))
}

/// Register the host platform OS timezone detector once at startup.
pub fn register_os_timezone_detector(detector: OsTimezoneDetector) {
    if OS_TIMEZONE_DETECTOR.set(detector).is_err() {
        // Already registered during earlier initialization.
    }
}

fn portable_os_fallback() -> Option<String> {
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let text = target.to_string_lossy();
        if Timezone::from_os_tag(&text).is_some() {
            return Some(text.into_owned());
        }
    }
    if let Ok(contents) = std::fs::read_to_string("/etc/timezone") {
        for line in contents.lines() {
            let trimmed = line.split('#').next().unwrap_or(line).trim();
            if !trimmed.is_empty() && Timezone::from_os_tag(trimmed).is_some() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Detect the current host/device [`Timezone`] using `TZ`, the registered
/// platform adapter, portable `/etc/localtime` fallback, and finally `UTC`.
pub fn detect_system_timezone() -> Timezone {
    let (tz, _) = detect_timezone_from_sources(
        |key| match std::env::var(key) {
            Ok(value) if !value.trim().is_empty() => Some(value),
            Ok(_) | Err(_) => None,
        },
        || {
            OS_TIMEZONE_DETECTOR
                .get()
                .and_then(|detector| detector())
                .or_else(portable_os_fallback)
        },
    );
    tz
}

/// Install or clear the process-active [`TimezoneSetting`].
pub fn set_active_timezone_setting(setting: Option<TimezoneSetting>) {
    let mut guard = active_setting_lock()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = setting;
}

/// Read the installed process-active [`TimezoneSetting`] (defaults to `Auto`).
pub fn active_timezone_setting() -> TimezoneSetting {
    active_setting_lock()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .unwrap_or(TimezoneSetting::Auto)
}

/// Resolve the currently active [`Timezone`] for the process.
pub fn active_timezone() -> Timezone {
    active_timezone_setting().resolve(detect_system_timezone())
}

/// Source (`Device` or `User`) of the process-active timezone.
pub fn active_timezone_source() -> TimezoneSource {
    active_timezone_setting().source()
}

/// Resolve the UTC offset for `utc` under the process-active timezone.
///
/// When an explicit timezone is installed, its IANA/TZif/POSIX rules always
/// win. In `auto` mode, honors a valid `TZ` env override (including raw POSIX
/// strings) or detected OS timezone, falling back to `UtcOffset::local_offset_at`
/// and then `UTC`.
pub(crate) fn active_offset_at(utc: OffsetDateTime) -> UtcOffset {
    match active_timezone_setting() {
        TimezoneSetting::Explicit(tz) => tz.offset_at(utc),
        TimezoneSetting::Auto => {
            if let Ok(raw_tz) = std::env::var("TZ") {
                let trimmed = raw_tz.trim();
                if !trimmed.is_empty() {
                    if let Some(tz) = Timezone::from_os_tag(trimmed) {
                        return tz.offset_at(utc);
                    }
                    if let Some(posix) = PosixTz::parse(trimmed) {
                        let secs = posix.offset_at_unix(utc.unix_timestamp());
                        return UtcOffset::from_whole_seconds(secs).unwrap_or(UtcOffset::UTC);
                    }
                }
            }
            if let Ok(offset) = UtcOffset::local_offset_at(utc) {
                return offset;
            }
            detect_system_timezone().offset_at(utc)
        }
    }
}

impl fmt::Display for Timezone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

impl FromStr for Timezone {
    type Err = ParseTimezoneError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_strict(s)
    }
}

impl Serialize for Timezone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name)
    }
}

impl<'de> Deserialize<'de> for Timezone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_strict(&raw).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for TimezoneSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TimezoneSetting {
    type Err = ParseTimezoneError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_strict(s)
    }
}

impl Serialize for TimezoneSetting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TimezoneSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_strict(&raw).map_err(serde::de::Error::custom)
    }
}
