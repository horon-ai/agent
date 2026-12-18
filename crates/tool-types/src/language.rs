//! Canonical user-facing UI and agent response language selection.
//!
//! Five canonical language codes are supported across `horon-agent` and
//! `horon-tui`: `en`, `ko`, `jp`, `zh`, and `es`. When configured as `auto`
//! (the default), the host OS/device locale is detected and normalized into
//! those five codes, falling back to `en` when the detected language is
//! unsupported or unreadable. Any explicit user language always overrides OS
//! detection.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Canonical resolved language for UI text and agent responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Language {
    #[default]
    En,
    Ko,
    Jp,
    Zh,
    Es,
}

/// Configured language preference: follow the host OS/device locale (`auto`,
/// the default) or pin one explicit [`Language`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LanguageSetting {
    /// Detect the host OS/device locale, falling back to `en` when unsupported
    /// or unavailable.
    #[default]
    Auto,
    /// User-specified language; always overrides OS detection.
    Explicit(Language),
}

/// Error returned when an explicit input string does not match `auto` or any
/// supported language code / alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseLanguageError {
    raw: String,
    allows_auto: bool,
}

impl ParseLanguageError {
    pub fn input(&self) -> &str {
        &self.raw
    }
}

impl fmt::Display for ParseLanguageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.allows_auto {
            write!(
                f,
                "unsupported language '{}': expected auto or one of en, ko, jp, zh, es (aliases: ja -> jp, cn -> zh)",
                self.raw
            )
        } else {
            write!(
                f,
                "unsupported language '{}': expected one of en, ko, jp, zh, es (aliases: ja -> jp, cn -> zh)",
                self.raw
            )
        }
    }
}

impl std::error::Error for ParseLanguageError {}

impl Language {
    /// Every supported canonical language in display order.
    pub const ALL: [Self; 5] = [Self::En, Self::Ko, Self::Jp, Self::Zh, Self::Es];

    /// Canonical code strings in display order.
    pub const CODES: [&'static str; 5] = ["en", "ko", "jp", "zh", "es"];

    /// Whether a POSIX locale token is neutral (`""`, `"C"`, `"C.UTF-8"`, `"POSIX"`).
    pub fn is_neutral_posix_locale(raw: &str) -> bool {
        let base = strip_locale_suffix(raw);
        base.is_empty() || base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix")
    }

    /// Normalize an OS locale tag (e.g. `"ko_KR.UTF-8"`, `"ja_JP"`, `"zh_TW"`,
    /// `"zh-Hant-HK"`, `"es-419"`, `"en_US"`) into one of the five supported
    /// canonical languages.
    ///
    /// Returns `None` for neutral POSIX locales (`C`, `POSIX`, empty) and for
    /// unsupported languages (such as `fr_FR` or `de_DE`).
    pub fn from_locale_tag(raw: &str) -> Option<Self> {
        let base = strip_locale_suffix(raw);
        if base.is_empty() || base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix") {
            return None;
        }
        let primary = base.split(['_', '-']).next().unwrap_or(base).trim();
        match primary.to_ascii_lowercase().as_str() {
            "en" | "eng" | "english" => Some(Self::En),
            "ko" | "kor" | "kr" | "korean" => Some(Self::Ko),
            "jp" | "ja" | "jpn" | "japanese" => Some(Self::Jp),
            "zh" | "cn" | "zho" | "chi" | "chinese" => Some(Self::Zh),
            "es" | "spa" | "spanish" | "espanol" => Some(Self::Es),
            _ => match base {
                "한국어" => Some(Self::Ko),
                "日本語" => Some(Self::Jp),
                "中文" => Some(Self::Zh),
                "Español" | "español" => Some(Self::Es),
                _ => None,
            },
        }
    }

    /// Resolve a raw OS locale tag to a supported [`Language`], falling back to
    /// [`Language::En`] whenever detection fails or the language is unsupported.
    pub fn resolve_os_locale(raw: Option<&str>) -> Self {
        raw.and_then(Self::from_locale_tag).unwrap_or(Self::En)
    }

    /// Parse a canonical code, alias, or locale tag into a canonical [`Language`].
    ///
    /// Accepts `en`, `ko`, `jp`, `zh`, `es`, aliases (`ja` -> `jp`, `cn` -> `zh`,
    /// `kr` -> `ko`), native names, and regional locale tags (`ko_KR`, `ja_JP`,
    /// `zh-CN`, `zh_TW`, `zh-Hant`, `es-419`). Rejects unknown or unsupported
    /// values (including `fr`, `fr_FR`, `C`, empty string).
    pub fn parse_strict(raw: &str) -> Result<Self, ParseLanguageError> {
        let trimmed = raw.trim();
        if let Some(lang) = Self::from_locale_tag(trimmed) {
            return Ok(lang);
        }
        Err(ParseLanguageError {
            raw: trimmed.to_string(),
            allows_auto: false,
        })
    }

    /// Canonical code persisted to config files and passed over the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ko => "ko",
            Self::Jp => "jp",
            Self::Zh => "zh",
            Self::Es => "es",
        }
    }

    /// English name used in system-prompt directives.
    pub const fn english_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ko => "Korean",
            Self::Jp => "Japanese",
            Self::Zh => "Chinese",
            Self::Es => "Spanish",
        }
    }

    /// Native display name shown in pickers and status messages.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ko => "한국어",
            Self::Jp => "日本語",
            Self::Zh => "中文",
            Self::Es => "Español",
        }
    }

    /// Combined code and native name (`"ko · 한국어"`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::En => "en · English",
            Self::Ko => "ko · 한국어",
            Self::Jp => "jp · 日本語",
            Self::Zh => "zh · 中文",
            Self::Es => "es · Español",
        }
    }

    /// Turn-context system-prompt directive appended to `dynamic_part` so the
    /// static prompt prefix stays cache-invariant while every agent, subagent,
    /// swarm worker, side consultation, and IRC wake answers in the configured
    /// language.
    pub fn prompt_directive(self) -> String {
        format!(
            "# Response Language\n\
             Configured user language: {} ({}, `{}`).\n\
             - Write every user-facing response in {} ({}): explanations, summaries, questions, error and recovery guidance, progress updates, and any message from subagents, swarm workers, side consultations, or IRC that is surfaced to the user.\n\
             - Follow this configured language even when the user's message, quoted text, or repository files are written in a different language. Switch languages only if the user explicitly asks in their prompt to reply in another specific language.\n\
             - Do not translate technical terms (`git`, `branch`, `commit`, `PR`, protocol and crate names), CLI commands, flags, code snippets, file paths, identifiers, log lines, or tool arguments; keep them in their original form.",
            self.native_name(),
            self.english_name(),
            self.as_str(),
            self.english_name(),
            self.native_name(),
        )
    }
}

impl LanguageSetting {
    /// Allowed setting values in UI picker order.
    pub const CHOICE_CODES: [&'static str; 6] = ["auto", "en", "ko", "jp", "zh", "es"];

    /// Parse `"auto"` or any supported explicit language code / alias / region tag.
    pub fn parse_strict(raw: &str) -> Result<Self, ParseLanguageError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        Language::parse_strict(trimmed)
            .map(Self::Explicit)
            .map_err(|_| ParseLanguageError {
                raw: trimmed.to_string(),
                allows_auto: true,
            })
    }

    /// Canonical value string (`"auto"`, `"en"`, `"ko"`, `"jp"`, `"zh"`, `"es"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Explicit(lang) => lang.as_str(),
        }
    }

    /// Whether this setting delegates to host OS locale detection.
    pub const fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    /// Resolve against a detected host OS [`Language`]. Explicit user selection
    /// always overrides the detected OS language.
    pub const fn resolve(self, detected: Language) -> Language {
        match self {
            Self::Auto => detected,
            Self::Explicit(lang) => lang,
        }
    }

    /// Format the effective-settings display string shared with `horon config show`
    /// and the `/settings` Daemon tab (`"auto (ko)"` when device-detected, or
    /// `"ko"` when explicitly configured).
    pub fn effective_display(self, detected: Language) -> String {
        match self {
            Self::Auto => format!("auto ({})", detected.as_str()),
            Self::Explicit(lang) => lang.as_str().to_string(),
        }
    }
}

/// Detect the effective host [`Language`] and raw locale tag from standard
/// locale environment variables (`LC_ALL`, `LC_MESSAGES`, `LANGUAGE`, `LANG`)
/// followed by the operating system's native locale callback.
///
/// Precedence:
/// 1. `LC_ALL` (if set and non-empty; neutral `C`/`POSIX` forces `en`).
/// 2. `LC_MESSAGES` (if set and non-neutral).
/// 3. First entry of colon-separated `LANGUAGE` (if non-neutral).
/// 4. `LANG` (if set and non-neutral).
/// 5. `os_native_locale()` (macOS CoreFoundation, Linux `/etc/locale.conf`,
///    Windows `GetUserDefaultLocaleName`).
/// 6. Fallback: `(Language::En, None)`.
pub fn detect_language_from_sources(
    env: impl Fn(&str) -> Option<String>,
    os_native_locale: impl FnOnce() -> Option<String>,
) -> (Language, Option<String>) {
    if let Some(raw) = env("LC_ALL") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if Language::is_neutral_posix_locale(trimmed) {
                return (Language::En, Some(trimmed.to_string()));
            }
            return (Language::resolve_os_locale(Some(trimmed)), Some(trimmed.to_string()));
        }
    }

    if let Some(raw) = env("LC_MESSAGES") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !Language::is_neutral_posix_locale(trimmed) {
            return (Language::resolve_os_locale(Some(trimmed)), Some(trimmed.to_string()));
        }
    }

    if let Some(raw) = env("LANGUAGE")
        && let Some(first) = raw.split(':').map(str::trim).find(|entry| !entry.is_empty())
        && !Language::is_neutral_posix_locale(first)
    {
        return (Language::resolve_os_locale(Some(first)), Some(first.to_string()));
    }

    if let Some(raw) = env("LANG") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !Language::is_neutral_posix_locale(trimmed) {
            return (Language::resolve_os_locale(Some(trimmed)), Some(trimmed.to_string()));
        }
    }

    if let Some(raw) = os_native_locale() {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !Language::is_neutral_posix_locale(trimmed) {
            return (Language::resolve_os_locale(Some(trimmed)), Some(trimmed.to_string()));
        }
    }

    (Language::En, None)
}

fn strip_locale_suffix(raw: &str) -> &str {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    trimmed.split(['.', '@']).next().unwrap_or(trimmed).trim()
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Language {
    type Err = ParseLanguageError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_strict(s)
    }
}

impl Serialize for Language {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_strict(&raw).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for LanguageSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LanguageSetting {
    type Err = ParseLanguageError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_strict(s)
    }
}

impl Serialize for LanguageSetting {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LanguageSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_strict(&raw).map_err(serde::de::Error::custom)
    }
}
