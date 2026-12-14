//! Five-language (`en`, `ko`, `jp`, `zh`, `es`) UI localization for `horon-tui`
//! with automatic fallback to English (`en`) whenever an entry is missing.
//!
//! Technical terms (`git`, `branch`, `commit`, `PR`, `MCP`, `OSC 52`,
//! `Markdown`, config keys, file names, slash command names, and key chord
//! spellings) stay untranslated across every language.

pub mod help_catalog;
pub mod settings_catalog;
pub mod ui_catalog;

pub use horon_agent_tool_types::{Language, LanguageSetting};
pub use ui_catalog::UiKey;

use horon_agent_tool_types::i18n::resolve_with_fallback;

use crate::commands::Group;
use crate::settings::{Provenance, layers::FileLayerKind};

/// Look up a UI string in `lang`, falling back to `Language::En` when missing.
pub fn ui(lang: Language, key: UiKey) -> &'static str {
    resolve_with_fallback(lang, |candidate| ui_catalog::lookup(candidate, key))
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
    resolve_with_fallback(lang, |candidate| help_catalog::lookup_local(candidate, name))
}

/// Localized one-line description for a harness runtime command.
pub fn harness_command_desc(lang: Language, name: &str) -> &'static str {
    resolve_with_fallback(lang, |candidate| help_catalog::lookup_harness(candidate, name))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Local;
    use crate::keys::ACTIONS;
    use crate::settings::registry::{DAEMON_EDITABLE, REGISTRY};
    use std::path::PathBuf;

    #[test]
    fn every_ui_key_has_non_empty_translations_in_all_five_languages() {
        for &key in UiKey::ALL {
            for lang in Language::ALL {
                let text = ui_catalog::lookup(lang, key)
                    .unwrap_or_else(|| panic!("missing UiKey translation for ({lang:?}, {key:?})"));
                assert!(!text.trim().is_empty(), "empty UiKey for ({lang:?}, {key:?})");
            }
        }
    }

    #[test]
    fn every_registered_setting_tab_group_label_and_desc_exists_in_all_five_languages() {
        let all_specs = REGISTRY.iter().chain(DAEMON_EDITABLE.iter());
        for spec in all_specs {
            for lang in Language::ALL {
                assert!(
                    settings_catalog::lookup_tab(lang, spec.ui.tab).is_some_and(|s| !s.is_empty()),
                    "missing tab translation for ({lang:?}, {})",
                    spec.ui.tab
                );
                assert!(
                    settings_catalog::lookup_group(lang, spec.ui.group).is_some_and(|s| !s.is_empty()),
                    "missing group translation for ({lang:?}, {})",
                    spec.ui.group
                );
                assert!(
                    settings_catalog::lookup_label(lang, spec.id).is_some_and(|s| !s.is_empty()),
                    "missing setting label for ({lang:?}, {})",
                    spec.id
                );
                assert!(
                    settings_catalog::lookup_description(lang, spec.id).is_some_and(|s| !s.is_empty()),
                    "missing setting description for ({lang:?}, {})",
                    spec.id
                );
            }
        }
        for lang in Language::ALL {
            assert!(
                settings_catalog::lookup_tab(lang, crate::overlays::settings::DAEMON_TAB)
                    .is_some_and(|s| !s.is_empty()),
                "missing Daemon tab translation for {lang:?}"
            );
        }
    }

    #[test]
    fn every_builtin_command_and_key_action_has_translations_in_all_five_languages() {
        for &cmd in Local::ALL_NAMES {
            for lang in Language::ALL {
                let desc = help_catalog::lookup_local(lang, cmd)
                    .unwrap_or_else(|| panic!("missing local command description for ({lang:?}, {cmd})"));
                assert!(!desc.trim().is_empty(), "empty local description for ({lang:?}, {cmd})");
            }
        }
        for action in ACTIONS {
            for lang in Language::ALL {
                let desc = help_catalog::lookup_action(lang, action.id)
                    .unwrap_or_else(|| panic!("missing action description for ({lang:?}, {})", action.id));
                assert!(
                    !desc.trim().is_empty(),
                    "empty action description for ({lang:?}, {})",
                    action.id
                );
            }
        }
    }

    #[test]
    fn missing_translation_falls_back_to_english_and_source_formatting_distinguishes_device_and_user() {
        let fallback = resolve_with_fallback(Language::Es, |lang| match lang {
            Language::En => Some("Settings"),
            _ => None,
        });
        assert_eq!(fallback, "Settings");

        assert_eq!(format_language_value("auto", Language::Ko), "auto (ko · 한국어)");
        assert_eq!(format_language_value("jp", Language::Ko), "jp · 日本語");

        assert_eq!(
            format_language_source(Language::Ko, "auto", &Provenance::Default),
            "기기 감지"
        );
        let user_src = format_language_source(
            Language::Ko,
            "en",
            &Provenance::File {
                layer: FileLayerKind::Global,
                path: PathBuf::from("/tmp/tui.toml"),
            },
        );
        assert!(user_src.starts_with("직접 지정 · "), "{user_src}");
        assert!(user_src.contains("/tmp/tui.toml"), "{user_src}");
    }
}
