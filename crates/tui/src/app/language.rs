//! `/language` command, language picker, and daemon language adoption.

use horon_agent_tool_types::{Language, LanguageSetting};

use super::{Action, App};
use crate::i18n::{self, UiKey};
use crate::overlays::picker::{Kind, Picker, Row};
use crate::overlays::settings::SettingChange;
use crate::settings::{DaemonSettings, Provenance, SettingValue};

impl App {
    /// `/language [auto|en|ko|jp|zh|es]`: open the picker when empty, or apply
    /// the requested language immediately across TUI and daemon.
    pub(crate) fn run_language(&mut self, arguments: &str) -> Option<Action> {
        let trimmed = arguments.trim();
        if trimmed.is_empty() {
            self.open_languages();
            return None;
        }
        if matches!(trimmed.to_ascii_lowercase().as_str(), "status" | "show") {
            let value = i18n::format_language_value(self.language_setting.as_str(), self.detected_language);
            let provenance = self
                .settings
                .provenance("language")
                .cloned()
                .unwrap_or(Provenance::Default);
            let source = i18n::format_language_source(self.language, self.language_setting.as_str(), &provenance);
            self.transcript.push_notice(format!("language: {value} ({source})"));
            return None;
        }
        match LanguageSetting::parse_strict(trimmed) {
            Ok(setting) => self.apply_language_choice(setting),
            Err(error) => {
                self.warn(error.to_string());
                None
            }
        }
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
            Ok(setting) => self.apply_language_choice(setting),
            Err(error) => {
                self.warn(error.to_string());
                None
            }
        }
    }

    /// Switch the active UI language immediately, queue persistence to `tui.toml`,
    /// and sync the daemon global configuration so subsequent agent replies use it.
    pub(crate) fn apply_language_choice(&mut self, setting: LanguageSetting) -> Option<Action> {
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
        self.transcript.push_notice(format!("language: {value} ({source})"));
        (!self.disconnected).then(|| Action::Runtime {
            command: horon_agent_sdk::RuntimeCommand::Language,
            arguments: vec!["global".to_string(), canonical],
        })
    }

    /// When TUI has no explicit language configured (`Provenance::Default` + `auto`)
    /// and the daemon reports an explicit user-configured language (for example via
    /// `config.toml`), adopt that language so UI and agent replies match.
    pub(crate) fn adopt_daemon_language_if_default(&mut self, daemon: &DaemonSettings) {
        if !self.language_setting.is_auto() || self.settings.provenance("language") != Some(&Provenance::Default) {
            return;
        }
        let Some(row) = daemon.rows().iter().find(|row| row.key == "language") else {
            return;
        };
        let raw = row.value.trim();
        if raw.starts_with("auto") {
            return;
        }
        if let Ok(LanguageSetting::Explicit(lang)) = LanguageSetting::parse_strict(raw) {
            self.language_setting = LanguageSetting::Explicit(lang);
            self.language = lang;
            self.commands.set_language(lang);
            if let Some(overlay) = self.overlay.as_mut() {
                overlay.set_language(self.language, self.detected_language);
            }
            if let Some(picker) = self.picker.as_mut() {
                picker.set_language(self.language);
            }
            if let Some(info) = self.info.as_mut() {
                info.set_language(self.language);
            }
        }
    }
}
