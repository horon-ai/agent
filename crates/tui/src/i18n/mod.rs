//! Five-language (`en`, `ko`, `jp`, `zh`, `es`) UI localization for `horon-tui`
//! with automatic fallback to English (`en`) whenever an entry is missing.
//!
//! Technical terms (`git`, `branch`, `commit`, `PR`, `MCP`, `OSC 52`,
//! `Markdown`, config keys, file names, slash command names, and key chord
//! spellings) stay untranslated across every language.

pub mod action_catalog;
pub mod daemon_catalog;
pub mod detail_catalog;
pub mod failure;
pub mod help_catalog;
pub mod notice_catalog;
pub mod report_catalog;
pub mod screen_catalog;
pub mod session_catalog;
pub mod session_format;
pub mod settings_catalog;
pub mod ui_catalog;

pub use action_catalog::ActionKey;
pub use detail_catalog::DetailKey;
pub use failure::turn_failure;
pub use horon_agent_tool_types::{Language, LanguageSetting};
pub use notice_catalog::NoticeKey;
pub use screen_catalog::ScreenKey;
pub use session_catalog::SessionKey;
pub use ui_catalog::UiKey;

use horon_agent_tool_types::i18n::resolve_with_fallback;
use horon_agent_tool_types::slash::describe;

use crate::commands::Group;
use crate::settings::{Provenance, layers::FileLayerKind};

/// Look up a UI string in `lang`, falling back to `Language::En` when missing.
pub fn ui(lang: Language, key: UiKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| ui_catalog::lookup(candidate, key))
}

/// Look up a string of the redesigned screen in `lang`, falling back to
/// `Language::En` when missing.
pub fn screen(lang: Language, key: ScreenKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| screen_catalog::lookup(candidate, key))
}

/// Look up a command notice or label in `lang`, falling back to `Language::En`.
pub fn notice(lang: Language, key: NoticeKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| notice_catalog::lookup(candidate, key))
}

/// Look up a picker preview, pin/artifact notice, or refusal in `lang`,
/// falling back to `Language::En`.
pub fn detail(lang: Language, key: DetailKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| detail_catalog::lookup(candidate, key))
}

/// Look up an action notice, warning, or report label in `lang`, falling back
/// to `Language::En`.
pub fn action(lang: Language, key: ActionKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| action_catalog::lookup(candidate, key))
}

/// Look up a session-panel, git-refusal, or runtime notice in `lang`, falling
/// back to `Language::En`.
pub fn session(lang: Language, key: SessionKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| session_catalog::lookup(candidate, key))
}

/// Format a `/stats` token usage report in `lang`.
pub fn format_stats(lang: Language, report: &horon_agent_sdk::UsageReport) -> String {
    action_catalog::format_stats(lang, report)
}

/// Format a `/session` overlay report in `lang`.
pub fn format_session_info(lang: Language, report: &crate::sdk_bridge::SessionInfoReport) -> String {
    session_catalog::format_session_info(lang, report)
}

/// Format a `/mcp` server list or probe report in `lang`.
pub fn format_mcp_report(lang: Language, report: &crate::sdk_bridge::McpReport) -> String {
    session_catalog::format_mcp_report(lang, report)
}

/// Format a `/diff` or `/commit` refusal in `lang`.
pub(crate) fn format_git_refusal(lang: Language, refusal: &crate::git_review::Refusal) -> String {
    session_catalog::format_git_refusal(lang, refusal)
}

/// Format the disconnected-queue notice in `lang`.
pub fn format_queued_cannot_send(lang: Language, waiting: usize) -> String {
    session(lang, SessionKey::QueuedCannotSend).replace("{waiting}", &waiting.to_string())
}

/// Format a finished background-job live notice in `lang`.
pub fn format_background_job_done(lang: Language, label: &str, summary: &str) -> String {
    session(lang, SessionKey::BackgroundJobDone)
        .replace("{label}", label)
        .replace("{summary}", summary)
}

/// Localize standard prompt/ask withdrawal reasons while preserving custom text.
pub fn prompt_reason<'a>(lang: Language, reason: &'a str) -> std::borrow::Cow<'a, str> {
    session_catalog::localize_prompt_reason(lang, reason)
}

/// Localize standard disconnect banner sentences while preserving custom text.
pub fn disconnect_reason(lang: Language, message: &str) -> String {
    session_catalog::localize_disconnect_reason(lang, message)
}

/// Localize standard `sdk_bridge::messages::describe` command-failure prefixes
/// while preserving English text verbatim and passing custom messages through.
pub fn command_failure<'a>(lang: Language, message: &'a str) -> std::borrow::Cow<'a, str> {
    action_catalog::localize_command_failure(lang, message)
}

/// Localize the daemon's standard turn-cancellation sentence, preserving any
/// custom interruption message unchanged.
pub fn interrupted(lang: Language, message: &str) -> String {
    if message == detail(Language::En, DetailKey::TurnInterrupted) {
        detail(lang, DetailKey::TurnInterrupted).to_string()
    } else {
        message.to_string()
    }
}

/// Format the display value for the `language` setting row in `/settings`.
///
/// - When configured as `"auto"`, shows both `"auto"` and the resolved device
///   language, e.g. `auto (ko · 한국어)`.
/// - When explicitly set to a canonical code (`en`, `ko`, `jp`, `zh`, `es`),
///   shows `code · NativeName`, e.g. `ko · 한국어`.
pub fn format_language_value(raw: &str, detected: Language) -> String {
    match LanguageSetting::parse_strict(raw) {
        Ok(LanguageSetting::Auto) => format!("auto ({})", detected.label()),
        Ok(LanguageSetting::Explicit(lang)) => lang.label().to_string(),
        Err(_) => raw.to_string(),
    }
}

/// Format the provenance/source badge for the `language` row in `/settings`,
/// clearly distinguishing device-detected (`기기 감지` / `device`) from
/// user-specified (`직접 지정` / `user`) values alongside the configuration layer.
pub fn format_language_source(lang: Language, raw: &str, provenance: &Provenance) -> String {
    let is_auto = matches!(LanguageSetting::parse_strict(raw), Ok(LanguageSetting::Auto));
    if is_auto {
        let device = ui(lang, UiKey::SourceDevice);
        match provenance {
            Provenance::Default => device.to_string(),
            other => format!("{device} · {}", format_provenance(lang, other)),
        }
    } else {
        let user = ui(lang, UiKey::SourceUser);
        format!("{user} · {}", format_provenance(lang, provenance))
    }
}

/// Format any setting row's provenance label in `lang` (exact existing English
/// wording for `Language::En`).
pub fn format_provenance(lang: Language, provenance: &Provenance) -> String {
    match provenance {
        Provenance::Default => ui(lang, UiKey::ProvDefault).to_string(),
        Provenance::Flag => ui(lang, UiKey::ProvCommandLine).to_string(),
        Provenance::Daemon => ui(lang, UiKey::ProvDaemon).to_string(),
        Provenance::Env { name } => format!("{} {name}", ui(lang, UiKey::ProvEnv)),
        Provenance::File { layer, path } => {
            let layer_label = match layer {
                FileLayerKind::Global => ui(lang, UiKey::ProvGlobal),
                FileLayerKind::Project => ui(lang, UiKey::ProvProject),
                FileLayerKind::Config => ui(lang, UiKey::ProvConfig),
            };
            format!("{layer_label} {}", path.display())
        }
    }
}

/// Localized display label for a `/settings` tab.
pub fn settings_tab(lang: Language, tab: &'static str) -> &'static str {
    resolve_with_fallback(lang, |candidate| settings_catalog::lookup_tab(candidate, tab)).if_empty_then(tab)
}

/// Localized display label for a `/settings` group.
pub fn settings_group(lang: Language, group: &'static str) -> &'static str {
    resolve_with_fallback(lang, |candidate| settings_catalog::lookup_group(candidate, group)).if_empty_then(group)
}

/// Localized display label for a setting `id`.
pub fn setting_label(lang: Language, id: &str, fallback_en: &'static str) -> &'static str {
    resolve_with_fallback(lang, |candidate| settings_catalog::lookup_label(candidate, id)).if_empty_then(fallback_en)
}

/// Localized one-sentence description for a setting `id`.
pub fn setting_description(lang: Language, id: &str, fallback_en: &'static str) -> &'static str {
    resolve_with_fallback(lang, |candidate| settings_catalog::lookup_description(candidate, id))
        .if_empty_then(fallback_en)
}

/// Localized header for a `/help` command group.
pub fn help_group(lang: Language, group: Group) -> &'static str {
    let key = match group {
        Group::Builtin => UiKey::HelpGroupBuiltin,
        Group::Harness => UiKey::HelpGroupHarness,
        Group::File => UiKey::HelpGroupFiles,
        Group::Skill => UiKey::HelpGroupSkills,
        Group::Path => UiKey::HelpGroupPaths,
        Group::Argument => UiKey::HelpGroupArguments,
    };
    ui(lang, key)
}

/// Localized one-line description for a built-in slash command.
pub fn local_command_desc(lang: Language, name: &str) -> &'static str {
    resolve_with_fallback(lang, |candidate| describe::lookup_local(candidate, name))
}

/// Localized one-line description for a harness runtime command.
pub fn harness_command_desc(lang: Language, name: &str) -> &'static str {
    resolve_with_fallback(lang, |candidate| describe::lookup_harness(candidate, name))
}

/// Localized one-line description for a keybinding action id in `/keys`.
pub fn action_desc(lang: Language, id: &str) -> &'static str {
    resolve_with_fallback(lang, |candidate| help_catalog::lookup_action(candidate, id))
}

/// Localized picker label for the `auto` language option.
pub fn auto_language_picker_label(lang: Language, detected: Language) -> String {
    format!("auto · {} ({})", ui(lang, UiKey::SourceDevice), detected.label())
}

trait StrFallback<'a> {
    fn if_empty_then(self, fallback: &'a str) -> &'a str;
}

impl<'a> StrFallback<'a> for &'a str {
    fn if_empty_then(self, fallback: &'a str) -> &'a str {
        if self.is_empty() { fallback } else { self }
    }
}
