//! Separate TUI display and daemon reply languages.

use horon_agent_tool_types::{Language, LanguageSetting};

use super::{Action, App};
use crate::i18n::{self, UiKey};
use crate::overlays::picker::{Kind, Picker, Row};
use crate::overlays::settings::SettingChange;
use crate::settings::{Provenance, SettingValue};

impl App {
    /// Pick the display language, or target the TUI/reply settings explicitly.
    /// The one-code shorthand keeps its existing combined behavior.
    pub(crate) fn run_language(&mut self, arguments: &str) -> Option<Action> {
        let arguments = arguments.trim();
        let (scope, value) = arguments.split_once(char::is_whitespace).unwrap_or((arguments, ""));
        let value = value.trim();
        match scope.to_ascii_lowercase().as_str() {
            "" | "ui" if value.is_empty() => {
                self.open_languages();
                None
            }
            "ui" => self.choose_language(value),
            "reply" => self.reply_language(value),
            "status" | "show" if value.is_empty() => {
                let value = i18n::format_language_value(self.language_setting.as_str(), self.detected_language);
                let provenance = self
                    .settings
                    .provenance("language")
                    .cloned()
                    .unwrap_or(Provenance::Default);
                let source = i18n::format_language_source(self.language, self.language_setting.as_str(), &provenance);
                self.transcript.push_notice(format!("TUI: {value} ({source})"));
                (!self.disconnected).then(|| language_command(vec!["status".into()]))
            }
            _ => match LanguageSetting::parse_strict(arguments) {
                Ok(setting) => {
                    self.apply_ui_language(setting);
                    (!self.disconnected).then(|| language_command(vec!["global".into(), setting.as_str().into()]))
                }
                Err(error) => {
                    self.warn(error.to_string());
                    None
                }
            },
        }
    }

    /// Send a reply-language command only to the daemon; its existing command
    /// owns persistence, session inheritance, and locale resolution.
    fn reply_language(&mut self, value: &str) -> Option<Action> {
        if self.disconnected {
            self.warn(crate::i18n::action(
                self.language,
                crate::i18n::ActionKey::ReplyLanguageDisconnected,
            ));
            return None;
        }
        let arguments = if value.is_empty() {
            vec!["status".into()]
        } else {
            value.split_whitespace().map(str::to_string).collect()
        };
        Some(language_command(arguments))
    }

    /// Open the interactive language picker listing `auto` (with detected device
    /// language) plus the five canonical languages.
    pub(crate) fn open_languages(&mut self) {
        let mut rows = Vec::with_capacity(Language::ALL.len() + 1);
        let auto_label = i18n::auto_language_picker_label(self.language, self.detected_language);
        let device_tag = i18n::ui(self.language, UiKey::SourceDevice);
        let user_tag = i18n::ui(self.language, UiKey::SourceUser);
        rows.push(
            Row::new(auto_label, "auto")
                .with_detail(device_tag)
                .marked(self.language_setting.is_auto())
                .with_search(vec![
                    "auto".to_string(),
                    self.detected_language.as_str().to_string(),
                    self.detected_language.english_name().to_string(),
                ]),
        );
        for lang in Language::ALL {
            let marked = self.language_setting == LanguageSetting::Explicit(lang);
            rows.push(
                Row::new(lang.label(), lang.as_str())
                    .with_detail(user_tag)
                    .marked(marked)
                    .with_search(vec![
                        lang.as_str().to_string(),
                        lang.english_name().to_string(),
                        lang.native_name().to_string(),
                    ]),
            );
        }
        let selected = match self.language_setting {
            LanguageSetting::Auto => 0,
            LanguageSetting::Explicit(lang) => Language::ALL
                .iter()
                .position(|candidate| *candidate == lang)
                .map_or(0, |index| index + 1),
        };
        let title = i18n::ui(self.language, UiKey::PickerTitleLanguage);
        self.picker = Some(Picker::at(Kind::Languages, title, rows, "", selected).with_language(self.language));
    }

    /// Apply a row selected from the language picker.
    pub(crate) fn choose_language(&mut self, value: &str) -> Option<Action> {
        match LanguageSetting::parse_strict(value) {
            Ok(setting) => {
                self.apply_ui_language(setting);
                None
            }
            Err(error) => {
                self.warn(error.to_string());
                None
            }
        }
    }

    /// Switch the active UI now and queue only the local `tui.toml` change.
    fn apply_ui_language(&mut self, setting: LanguageSetting) {
        self.language_setting = setting;
        self.language = setting.resolve(self.detected_language);
        self.commands.set_language(self.language);
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.set_language(self.language, self.detected_language);
        }
        if let Some(picker) = self.picker.as_mut() {
            picker.set_language(self.language);
        }
        if let Some(info) = self.info.as_mut() {
            info.set_language(self.language);
        }
        let canonical = setting.as_str().to_string();
        self.pending_change = Some(SettingChange {
            id: "language",
            value: SettingValue::Str(canonical.clone()),
        });
        let value = i18n::format_language_value(&canonical, self.detected_language);
        let source = if setting.is_auto() {
            i18n::ui(self.language, UiKey::SourceDevice)
        } else {
            i18n::ui(self.language, UiKey::SourceUser)
        };
        self.transcript.push_notice(
            i18n::session(self.language, i18n::SessionKey::LanguageChanged)
                .replace("{value}", &value)
                .replace("{source}", source),
        );
    }
}

fn language_command(arguments: Vec<String>) -> Action {
    Action::Runtime {
        command: horon_agent_sdk::RuntimeCommand::Language,
        arguments,
    }
}
