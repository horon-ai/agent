//! `/timezone` (alias `/tz`) command handler and picker selection logic for
//! `horon-tui`.

use horon_agent_sdk::RuntimeCommand;
use horon_agent_tool_types::{TimezoneSetting, active_timezone_setting, set_active_timezone_setting};

use super::{Action, App};
use crate::overlays::picker::{Kind, Picker};
use crate::overlays::settings::SettingChange;
use crate::settings::SettingValue;

impl App {
    /// `/timezone` / `/tz`: bare opens the searchable IANA timezone picker;
    /// `status`/`show` prints the active timezone and source; `reset` resets to
    /// `auto`; `session <tz|auto|clear>` updates only the daemon session; any
    /// valid `auto` or IANA name saves globally and syncs the daemon right away.
    pub(crate) fn run_timezone(&mut self, arguments: &str) -> Option<Action> {
        let trimmed = arguments.trim();
        if trimmed.is_empty() {
            return self.open_timezones();
        }

        let words: Vec<&str> = trimmed.split_whitespace().collect();
        match words.as_slice() {
            ["status"] | ["show"] => {
                let current = active_timezone_setting();
                let value = crate::timezone::format_setting_value(current.as_str());
                let source = current.source().label();
                self.transcript.push_notice(format!("timezone: {value} ({source})"));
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
                    self.warn("the harness connection is gone; session timezone cannot be changed");
                    return None;
                }
                Some(Action::Runtime {
                    command: RuntimeCommand::Timezone,
                    arguments: vec!["session".to_string(), (*arg).to_string()],
                })
            }
            [single] => self.apply_timezone_choice(single),
            _ => {
                self.warn("Usage: /timezone [status|auto|<IANA-timezone>|session <auto|clear|IANA-timezone>|reset]");
                None
            }
        }
    }

    /// Open the searchable timezone picker with `auto` (device-detected) first
    /// followed by common zones and the full IANA catalog.
    fn open_timezones(&mut self) -> Option<Action> {
        let (rows, start) = crate::timezone::picker_rows_in(self.language);
        let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleTimezone);
        self.picker = Some(
            Picker::at(Kind::Timezones, title, rows, "no timezones available", start).with_language(self.language),
        );
        None
    }

    /// Validate, apply locally, schedule persistence to `tui.toml`, and sync
    /// the daemon with `RuntimeCommand::Timezone`.
    pub(crate) fn apply_timezone_choice(&mut self, raw: &str) -> Option<Action> {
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
        self.transcript
            .push_notice(format!("timezone set to {display} ({})", parsed.source().label()));
        if self.disconnected {
            return None;
        }
        Some(Action::Runtime {
            command: RuntimeCommand::Timezone,
            arguments: vec![canonical],
        })
    }
}
