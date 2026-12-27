//! `/timezone` (alias `/tz`) command handler and picker selection logic for
//! `horon-tui`.

use horon_agent_sdk::RuntimeCommand;
use horon_agent_tool_types::{TimezoneSetting, active_timezone_setting, set_active_timezone_setting};

use super::{Action, App};
use crate::i18n::{self, DetailKey};
use crate::overlays::picker::{Kind, Picker};
use crate::overlays::settings::SettingChange;
use crate::settings::SettingValue;

fn timezone_source_label(lang: i18n::Language, setting: TimezoneSetting) -> &'static str {
    let key = if setting.is_auto() {
        DetailKey::TimezoneSourceDetected
    } else {
        DetailKey::TimezoneSourceUser
    };
    i18n::detail(lang, key)
}

impl App {
    /// `/timezone` / `/tz`: bare opens the searchable IANA timezone picker;
    /// `status`/`show` prints the active timezone and source; `reset` resets to
    /// `auto`; `session <tz|auto|clear>` updates only the daemon session; any
    /// valid `auto` or IANA name saves globally and syncs the daemon right away.
    pub(crate) fn run_timezone(&mut self, arguments: &str) -> Option<Action> {
        let lang = self.language;
        let trimmed = arguments.trim();
        if trimmed.is_empty() {
            return self.open_timezones();
        }

        let words: Vec<&str> = trimmed.split_whitespace().collect();
        match words.as_slice() {
            ["status"] | ["show"] => {
                let current = active_timezone_setting();
                let value = crate::timezone::format_setting_value(current.as_str());
                let source = timezone_source_label(lang, current);
                self.transcript.push_notice(
                    i18n::detail(lang, DetailKey::TimezoneStatusLine)
                        .replace("{value}", &value)
                        .replace("{source}", source),
                );
                if !self.disconnected {
                    return Some(Action::Runtime {
                        command: RuntimeCommand::Timezone,
                        arguments: vec!["status".to_string()],
                    });
                }
                None
            }
            ["reset"] => self.apply_timezone_choice("auto"),
            ["session", arg] => {
                if !arg.eq_ignore_ascii_case("clear")
                    && !arg.eq_ignore_ascii_case("default")
                    && let Err(err) = TimezoneSetting::parse_strict(arg)
                {
                    self.warn(err.to_string());
                    return None;
                }
                if self.disconnected {
                    self.warn(i18n::detail(lang, DetailKey::TimezoneSessionDisconnected));
                    return None;
                }
                Some(Action::Runtime {
                    command: RuntimeCommand::Timezone,
                    arguments: vec!["session".to_string(), (*arg).to_string()],
                })
            }
            [single] => self.apply_timezone_choice(single),
            _ => {
                self.warn(i18n::detail(lang, DetailKey::TimezoneUsage));
                None
            }
        }
    }

    /// Open the searchable timezone picker with `auto` (device-detected) first
    /// followed by common zones and the full IANA catalog.
    fn open_timezones(&mut self) -> Option<Action> {
        let lang = self.language;
        let (rows, start) = crate::timezone::picker_rows_in(lang);
        let title = i18n::ui(lang, i18n::UiKey::PickerTitleTimezone);
        let empty = i18n::detail(lang, DetailKey::TimezonePickerEmpty);
        self.picker = Some(Picker::at(Kind::Timezones, title, rows, empty, start).with_language(lang));
        None
    }

    /// Validate, apply locally, schedule persistence to `tui.toml`, and sync
    /// the daemon with `RuntimeCommand::Timezone`.
    pub(crate) fn apply_timezone_choice(&mut self, raw: &str) -> Option<Action> {
        let lang = self.language;
        let parsed = match TimezoneSetting::parse_strict(raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.warn(err.to_string());
                return None;
            }
        };
        let canonical = parsed.as_str().to_string();
        set_active_timezone_setting(Some(parsed));
        self.pending_change = Some(SettingChange {
            id: "timezone",
            value: SettingValue::Str(canonical.clone()),
        });
        let display = crate::timezone::format_setting_value(&canonical);
        let source = timezone_source_label(lang, parsed);
        self.transcript.push_notice(
            i18n::detail(lang, DetailKey::TimezoneSetLine)
                .replace("{value}", &display)
                .replace("{source}", source),
        );
        if self.disconnected {
            return None;
        }
        Some(Action::Runtime {
            command: RuntimeCommand::Timezone,
            arguments: vec![canonical],
        })
    }
}
