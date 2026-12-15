//! Settings that change behavior as they are applied rather than on the next
//! drawing call.
//!
//! `transcript.tool_output_lines` is a number, so a settings file can hold a
//! `-1` that is not a row count. A value that cannot be used falls back to the
//! default instead of reading as "hide the preview", and a usable one is
//! applied as written.
//!
//! The status line's own two choices are checked the same way: a settings
//! snapshot the client resolves, applied through the path a settings save and a
//! file reload both take, changes the row the next frame draws. The motion
//! preset is read instead of the spinner, so a still or static one stops the
//! loop from asking for frames. `models.shortlist` is read from the settings on
//! every refresh, because the cycle reads it on the press. `title.state`
//! follows the same path into the app, where the event loop reads it before it
//! writes the window title.

use std::path::Path;
use std::sync::mpsc;

use horon_agent_sdk::api::ApiEvent;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

use crate::app::App;
use crate::overlays::settings::SettingsOverlay;
use crate::settings::{DaemonSettings, Settings, Sources, layers::LayerSet};
use crate::theme::ThemeLoader;
use crate::tool_line::DEFAULT_OUTPUT_LINES;

/// An app with no connection: `refresh_settings` only reads the settings and
/// the transcript.
fn app() -> App {
    let (_sender, receiver) = mpsc::channel();
    App::new("socket · session".to_string(), receiver)
}

/// The settings a global `tui.toml` holding `text` resolves to.
fn settings_with(dir: &Path, text: &str) -> Settings {
    let global = dir.join("tui.toml");
    std::fs::write(&global, text).expect("write the fixture settings file");
    let sources = Sources {
        global,
        project: None,
        configs: Vec::new(),
    };
    let mut warnings = Vec::new();
    let mut layers = LayerSet::new(&sources);
    layers.refresh(&mut warnings);
    let (settings, resolve_warnings) = layers.resolve(|_: &str| None);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(resolve_warnings.is_empty(), "{resolve_warnings:?}");
    settings
}

#[test]
fn a_negative_tool_output_lines_falls_back_to_the_default() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(dir.path(), "[transcript]\ntool_output_lines = -1\n"));
    assert_eq!(app.transcript.tool_output_lines(), DEFAULT_OUTPUT_LINES);
}

#[test]
fn a_countable_tool_output_lines_is_applied() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(dir.path(), "[transcript]\ntool_output_lines = 6\n"));
    assert_eq!(app.transcript.tool_output_lines(), 6);
}

/// The glyph the status line draws for a turn in flight, read from the segment
/// itself rather than from the app's private helper.
fn spinner(app: &App) -> Option<&'static str> {
    app.status_data().spinner
}

#[test]
fn motion_full_animates_a_running_turn_and_reduced_freezes_it() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(dir.path(), "[motion]\nspinner_interval = 40\n"));
    app.pending_turn = true;

    app.motion_frame = 0;
    let first = spinner(&app).expect("a full preset draws a spinner");
    app.motion_frame = 1;
    let second = spinner(&app).expect("a full preset draws a spinner");
    assert_ne!(first, second, "the spinner did not advance between frames");

    app.refresh_settings(&settings_with(dir.path(), "[motion]\npreset = \"reduced\"\n"));
    assert!(!app.animating(), "a still spinner asked the loop for frames");
    app.motion_frame = 0;
    let frozen = spinner(&app).expect("a reduced preset keeps one frame");
    app.motion_frame = 3;
    assert_eq!(spinner(&app), Some(frozen), "a reduced preset advanced the spinner");
    assert_eq!(frozen, app.symbols.spinner[0]);
}

#[test]
fn motion_static_draws_no_spinner_and_no_idle_frame() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(dir.path(), "[motion]\npreset = \"static\"\n"));
    app.pending_turn = true;
    assert_eq!(spinner(&app), None, "a static preset drew a spinner");
    assert!(!app.animating(), "a static preset asked the loop for frames");

    // A prompt and a lost connection already say more than a turning mark, so
    // even a full preset stops drawing one for them.
    app.refresh_settings(&settings_with(dir.path(), "[motion]\npreset = \"full\"\n"));
    assert!(spinner(&app).is_some());
    assert!(app.animating(), "a full preset animating a turn asked for no frame");
    app.disconnected = true;
    assert_eq!(spinner(&app), None, "a lost connection kept the spinner");
    assert!(!app.animating(), "a lost connection kept animating");
}

#[test]
fn a_refused_motion_number_is_reported_and_the_default_cadence_stays() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(dir.path(), "[motion]\nmax_fps = 0\n"));
    let warnings: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("motion.max_fps"), "{warnings:?}");
    assert_eq!(app.motion, crate::settings::Motion::default());
}

/// A theme loader reading a directory of its own, so a test never looks at the
/// real `$HORON_HOME`.
fn theme_loader(dir: &Path) -> ThemeLoader {
    ThemeLoader::in_dir(dir.join("themes"))
}

/// The bottom line the app draws, as its cells read, and the background each
/// cell was painted with.
fn drawn_status_row(app: &mut App) -> (String, Vec<Color>) {
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("test backend");
    crate::draw(&mut terminal, app).expect("draw the frame");
    let buffer = terminal.backend().buffer().clone();
    for y in 0..buffer.area.height {
        let mut text = String::new();
        let mut backgrounds = Vec::new();
        for x in 0..buffer.area.width {
            let Some(cell) = buffer.cell((x, y)) else { continue };
            text.push_str(cell.symbol());
            backgrounds.push(cell.bg);
        }
        if text.contains("claude-sonnet-4") {
            return (text, backgrounds);
        }
    }
    panic!("the status line is not on screen");
}

#[test]
fn a_saved_status_line_style_reaches_the_drawn_bottom_line() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut themes = theme_loader(dir.path());
    let mut app = app();
    app.apply_event(&ApiEvent::ModelInfo {
        session_id: "s1".into(),
        provider: Some("anthropic".into()),
        model: Some("claude-sonnet-4".into()),
        reasoning_effort: None,
        auth_method: None,
    });

    // The defaults keep the glyph set's mark and the theme's background.
    crate::apply_settings(&mut app, &settings_with(dir.path(), ""), &mut themes);
    let (text, backgrounds) = drawn_status_row(&mut app);
    let themed = app.theme.status.status_bg;
    assert_ne!(themed, Color::Reset, "the default paints the theme's colour");
    assert!(text.contains("idle · claude-sonnet-4"), "{text:?}");
    assert!(
        backgrounds.iter().all(|background| *background == themed),
        "the theme's colour is not on every cell of the row: {backgrounds:?}"
    );

    // A file edit, resolved again, changes both the mark and the background the
    // next frame draws.
    let styled = settings_with(
        dir.path(),
        "[statusline]\nseparator = \"bar\"\nbackground = \"terminal\"\n",
    );
    crate::apply_settings(&mut app, &styled, &mut themes);
    let (text, backgrounds) = drawn_status_row(&mut app);
    assert!(text.contains("idle | claude-sonnet-4"), "{text:?}");
    assert!(!text.contains('·'), "the glyph set's mark survived: {text:?}");
    assert!(
        backgrounds.iter().all(|background| *background == Color::Reset),
        "the line is still painted: {backgrounds:?}"
    );
}

#[test]
fn the_model_shortlist_comes_from_the_settings_file() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(
        dir.path(),
        "[models]\nshortlist = [\"alpha\", \"beta\"]\n",
    ));
    app.show_models(vec!["alpha".to_string(), "beta".to_string()], Some("alpha".to_string()));
    app.model = Some("alpha".to_string());

    // The cycle reads the list the file declared, in its order.
    assert_eq!(
        app.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('p'),
            crossterm::event::KeyModifiers::CONTROL,
        )),
        Some(crate::app::Action::Model("beta".to_string()))
    );
}

#[test]
fn a_repeated_shortlist_entry_warns_once_per_file_edit() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    let settings = settings_with(dir.path(), "[models]\nshortlist = [\"alpha\", \"alpha\"]\n");
    app.refresh_settings(&settings);
    let warnings = app
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, crate::transcript::Item::Warning(text) if text.contains("twice")))
        .count();
    assert_eq!(warnings, 1, "the repeated entry was not named once");

    // A second refresh of the same file is a save, not an edit: the warning is
    // not repeated for a file that did not change.
    app.refresh_settings(&settings);
    let warnings = app
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, crate::transcript::Item::Warning(text) if text.contains("twice")))
        .count();
    assert_eq!(warnings, 1, "the same file warned again");
}

#[test]
fn choosing_a_memory_backend_asks_the_daemon_to_save_it() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    let themes = dir.path().join("themes");
    let mut overlay = SettingsOverlay::with_settings(themes, &Settings::defaults());
    overlay.set_daemon(DaemonSettings::from(vec![horon_agent_sdk::api::EffectiveSetting {
        key: "memory.backend".to_string(),
        label: "Memory backend".to_string(),
        value: "mnemopi".to_string(),
        source: horon_agent_sdk::api::SettingSource::Default,
        origin: None,
    }]));
    assert!(overlay.select_tab("Memory"));
    assert!(overlay.select_id("memory.backend"));
    app.overlay = Some(overlay);

    // Enter opens the pick list on the reported value; Down moves to `local`;
    // Enter confirms it. The client never writes a client settings file here:
    // the daemon owns the key, so the change leaves as its own command.
    let key = |code| crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE);
    assert_eq!(app.on_key(key(crossterm::event::KeyCode::Enter)), None);
    assert_eq!(app.on_key(key(crossterm::event::KeyCode::Down)), None);
    let action = app
        .on_key(key(crossterm::event::KeyCode::Enter))
        .expect("the choice produced an action");
    match action {
        crate::app::Action::Runtime {
            command: horon_agent_sdk::RuntimeCommand::Memory,
            arguments,
        } => assert_eq!(
            arguments,
            vec!["backend".to_string(), "global".to_string(), "local".to_string()]
        ),
        other => panic!("expected the daemon memory command, got {other:?}"),
    }
    assert!(
        app.take_setting_change().is_none(),
        "a daemon-owned key was written as a client setting"
    );
}

#[test]
fn the_title_state_setting_reaches_the_app() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    app.refresh_settings(&settings_with(dir.path(), ""));
    assert!(!app.title_state, "the title state is on before anything asked for it");

    app.refresh_settings(&settings_with(dir.path(), "[title]\nstate = true\n"));
    assert!(app.title_state, "the setting did not reach the window title");
}

#[test]
fn charts_toggle_invalidates_scroll_heights_and_recomputes_rows() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut app = app();
    for turn in 0..4 {
        app.transcript.push_user(format!("turn {turn}"));
    }
    app.transcript.push_assistant(
        "| 지표 | 반영 전 | 반영 후 |\n\
         | --- | ---: | ---: |\n\
         | 분당 경험치 | 103,369 | **355,108** |\n\
         | 지연 시간 | 42 ms | **12 ms** |\n",
    );

    app.scroll.up(3);
    let mut terminal = Terminal::new(TestBackend::new(96, 16)).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw held frame with charts on");
    let height_with_charts = app
        .scroll
        .total_height()
        .expect("held frame measured conversation height with charts on");

    app.refresh_settings(&settings_with(dir.path(), "[transcript]\ncharts = false\n"));
    assert!(
        app.scroll.heights().is_none(),
        "toggling transcript.charts off must invalidate cached scroll heights"
    );

    crate::draw(&mut terminal, &mut app).expect("draw held frame with charts off");
    let height_without_charts = app
        .scroll
        .total_height()
        .expect("held frame re-measured conversation height with charts off");
    assert!(
        height_without_charts < height_with_charts,
        "disabling transcript.charts must shrink measured height ({height_without_charts} vs {height_with_charts})"
    );

    app.refresh_settings(&settings_with(dir.path(), "[transcript]\ncharts = true\n"));
    assert!(app.scroll.heights().is_none());
    crate::draw(&mut terminal, &mut app).expect("draw held frame with charts restored");
    assert_eq!(app.scroll.total_height(), Some(height_with_charts));
}

#[test]
fn memory_controls_send_validated_edits_without_optimistic_ui_or_local_save() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use horon_agent_sdk::api::{EffectiveSetting, SettingSource};

    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    let mut overlay = SettingsOverlay::with_settings(dir.path().into(), &Settings::defaults());
    overlay.set_daemon(DaemonSettings::from(vec![
        EffectiveSetting {
            key: "mnemopi.recall_limit".into(),
            label: "Recall result limit".into(),
            value: "8".into(),
            source: SettingSource::Env,
            origin: Some("MNEMOPI_RECALL_LIMIT".into()),
        },
        EffectiveSetting {
            key: "hindsight.auto_retain".into(),
            label: "Automatic remote retention".into(),
            value: "false".into(),
            source: SettingSource::File,
            origin: Some("config.toml".into()),
        },
    ]));
    assert!(overlay.select_id("mnemopi.recall_limit"));
    app.overlay = Some(overlay);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    assert!(app.on_key(key(KeyCode::Enter)).is_none());
    assert!(app.on_key(key(KeyCode::Backspace)).is_none());
    assert!(app.on_key(key(KeyCode::Char('0'))).is_none());
    assert!(app.on_key(key(KeyCode::Enter)).is_none());
    assert!(app.overlay.as_ref().unwrap().error().unwrap().contains("1 to 200"));
    assert!(app.on_key(key(KeyCode::Backspace)).is_none());
    assert!(app.on_key(key(KeyCode::Char('9'))).is_none());
    assert!(matches!(app.on_key(key(KeyCode::Enter)),
        Some(crate::app::Action::Runtime { command: horon_agent_sdk::RuntimeCommand::Memory, arguments })
            if arguments == ["config", "set", "mnemopi.recall_limit", "9"]
    ));
    assert_eq!(
        app.overlay.as_ref().unwrap().value("mnemopi.recall_limit"),
        Some(&crate::settings::SettingValue::Number(8))
    );
    assert!(app.take_setting_change().is_none());
    assert!(matches!(
        app.on_key(key(KeyCode::Char('r'))),
        Some(crate::app::Action::DaemonSettings)
    ));

    // An unreported control on an older daemon cannot produce a write.
    assert!(app.overlay.as_mut().unwrap().select_id("memories.max_rollout_age_days"));
    assert!(app.on_key(key(KeyCode::Enter)).is_none());
    assert!(!app.overlay.as_ref().unwrap().is_editing());

    // Remote retention requires a dedicated choice and an explicit confirmation.
    assert!(app.overlay.as_mut().unwrap().select_id("hindsight.auto_retain"));
    assert!(app.on_key(key(KeyCode::Enter)).is_none());
    assert!(app.on_key(key(KeyCode::Down)).is_none());
    assert!(app.on_key(key(KeyCode::Esc)).is_none());
    assert_eq!(
        app.overlay.as_ref().unwrap().value("hindsight.auto_retain"),
        Some(&crate::settings::SettingValue::Bool(false))
    );
}
