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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlays::settings::{Outcome as SettingsOutcome, SettingsOverlay};
    use crate::settings::Settings;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use horon_agent_tool_types::{Timezone, set_active_timezone_setting};
    use std::path::PathBuf;
    use std::sync::mpsc;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn timezone_command_opens_picker_sets_valid_zones_and_rejects_invalid_input() {
        let (_tx, rx) = mpsc::channel();
        let mut app = App::new("test".into(), rx);
        set_active_timezone_setting(Some(TimezoneSetting::Auto));

        assert!(app.run_timezone("").is_none());
        let picker = app.picker.as_ref().expect("timezone picker must open");
        assert_eq!(picker.kind(), Kind::Timezones);
        app.picker = None;

        let action = app.run_timezone("asia/seoul");
        assert_eq!(
            action,
            Some(Action::Runtime {
                command: RuntimeCommand::Timezone,
                arguments: vec!["Asia/Seoul".to_string()],
            })
        );
        assert_eq!(
            app.take_setting_change(),
            Some(SettingChange {
                id: "timezone",
                value: SettingValue::Str("Asia/Seoul".to_string()),
            })
        );
        assert_eq!(
            active_timezone_setting(),
            TimezoneSetting::Explicit(Timezone::parse_strict("Asia/Seoul").expect("seoul"))
        );

        let bad_action = app.run_timezone("Mars/Olympus");
        assert!(bad_action.is_none());
        assert!(app.take_setting_change().is_none());

        let reset = app.run_timezone("auto");
        assert_eq!(
            reset,
            Some(Action::Runtime {
                command: RuntimeCommand::Timezone,
                arguments: vec!["auto".to_string()],
            })
        );
        assert_eq!(active_timezone_setting(), TimezoneSetting::Auto);
        set_active_timezone_setting(None);
    }

    #[test]
    fn settings_overlay_displays_timezone_source_and_rejects_invalid_edit_inline() {
        let settings = Settings::defaults();
        let mut overlay = SettingsOverlay::with_settings(PathBuf::from("/tmp"), &settings);
        overlay.set_language(
            horon_agent_tool_types::Language::Ko,
            horon_agent_tool_types::Language::Ko,
        );
        assert!(overlay.select_id("timezone"));

        let row = overlay.selected().expect("timezone row");
        assert_eq!(row.text(), "auto");

        // Render /settings in Korean and verify both the active value and
        // device-detected source badge render identically to the language row.
        let theme = crate::theme::Theme::default();
        let symbols = crate::theme::Symbols::default();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 32)).expect("test backend");
        terminal
            .draw(|frame| {
                let area = frame.area();
                crate::overlays::settings::draw(frame, area, &overlay, &theme, symbols);
            })
            .expect("draw settings overlay");
        let buf = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                rendered.push_str(sym);
                let step = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                x = x.saturating_add(step);
            }
            rendered.push('\n');
        }
        assert!(rendered.contains("시간대"), "missing Korean label in:\n{rendered}");
        assert!(
            rendered.contains("auto ("),
            "missing resolved auto value in:\n{rendered}"
        );
        assert!(
            rendered.contains("기기 감지"),
            "missing device source badge in:\n{rendered}"
        );

        // Enter edit mode, type an invalid zone, confirm -> inline error stays open.
        assert_eq!(overlay.on_key(key(KeyCode::Enter)), SettingsOutcome::Handled);
        for _ in 0..4 {
            overlay.on_key(key(KeyCode::Backspace));
        }
        for ch in "Invalid/Zone".chars() {
            overlay.on_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(overlay.on_key(key(KeyCode::Enter)), SettingsOutcome::Handled);
        assert!(overlay.is_editing());
        assert!(overlay.error().is_some_and(|msg| msg.contains("Invalid/Zone")));

        // Replace with a valid lower-case IANA name -> normalized canonical change emitted.
        for _ in 0.."Invalid/Zone".len() {
            overlay.on_key(key(KeyCode::Backspace));
        }
        for ch in "america/new_york".chars() {
            overlay.on_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(
            overlay.on_key(key(KeyCode::Enter)),
            SettingsOutcome::Change(SettingChange {
                id: "timezone",
                value: SettingValue::Str("America/New_York".to_string()),
            })
        );
    }

    #[test]
    fn cli_args_parse_timezone_and_tz_alias_and_reject_invalid_values() {
        let parsed = crate::Args::parse(["--timezone".into(), "asia/seoul".into()]).expect("valid --timezone");
        assert_eq!(
            parsed.timezone,
            Some(TimezoneSetting::Explicit(
                Timezone::parse_strict("Asia/Seoul").expect("seoul")
            ))
        );
        let alias = crate::Args::parse(["--tz=auto".into()]).expect("valid --tz=auto");
        assert_eq!(alias.timezone, Some(TimezoneSetting::Auto));
        assert!(crate::Args::parse(["--timezone".into(), "Not/Real".into()]).is_err());
    }
}
