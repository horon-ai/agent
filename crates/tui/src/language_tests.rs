//! End-to-end TUI localization tests: OS-detected `auto` default with
//! device/user provenance, separate TUI and reply commands, local persistence,
//! shorthand compatibility, explicit override vs `auto` reset, and
//! `--language` CLI flag parsing.

use std::sync::mpsc;

use horon_agent_tool_types::{Language, LanguageSetting};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::Args;
use crate::app::{Action, App};
use crate::settings::{Reloader, Sources};
use crate::theme::ThemeLoader;

fn make_fixture() -> (tempfile::TempDir, Reloader, App, ThemeLoader) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let sources = Sources {
        global: home.join("tui.toml"),
        project: None,
        configs: Vec::new(),
    };
    let reloader = Reloader::new(sources);
    let (_tx, rx) = mpsc::channel();
    let mut app = App::new("socket".to_string(), rx);
    let themes_dir = home.join("themes");
    app.themes_dir = themes_dir.clone();
    let mut themes = ThemeLoader::in_dir(themes_dir);
    crate::apply_settings(&mut app, reloader.settings(), &mut themes);
    (dir, reloader, app, themes)
}

fn render_screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(110, 32)).expect("test backend");
    crate::draw(&mut terminal, app).expect("draw frame");
    let buf = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            let step = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
            x = x.saturating_add(step);
        }
        out.push('\n');
    }
    out
}

#[test]
fn auto_language_uses_detected_device_locale_and_renders_korean_settings_with_device_badge() {
    let (_dir, reloader, mut app, mut themes) = make_fixture();
    app.detected_language = Language::Ko;
    crate::apply_settings(&mut app, reloader.settings(), &mut themes);
    assert_eq!(app.language_setting, LanguageSetting::Auto);
    assert_eq!(app.language, Language::Ko);

    app.open_settings();
    let frame = render_screen(&mut app);
    for expected in ["설정", "화면", "언어", "auto (ko · 한국어)", "기기 감지"] {
        assert!(frame.contains(expected), "missing `{expected}` in:\n{frame}");
    }
}

#[test]
fn slash_language_alias_switches_tui_to_japanese_immediately_syncs_daemon_and_persists_canonical_code() {
    let (dir, mut reloader, mut app, mut themes) = make_fixture();
    app.detected_language = Language::En;
    crate::apply_settings(&mut app, reloader.settings(), &mut themes);

    let action = app.run_language("ja").expect("sync action for daemon");
    match action {
        Action::Runtime {
            command: horon_agent_sdk::RuntimeCommand::Language,
            arguments,
        } => assert_eq!(arguments, vec!["global".to_string(), "jp".to_string()]),
        other => panic!("expected RuntimeCommand::Language, got {other:?}"),
    }
    assert_eq!(app.language_setting, LanguageSetting::Explicit(Language::Jp));
    assert_eq!(app.language, Language::Jp);

    crate::flush_setting_change(&mut app, &mut reloader, &mut themes);
    let saved = std::fs::read_to_string(dir.path().join("home").join("tui.toml")).expect("read tui.toml");
    assert!(saved.contains("language = \"jp\""), "{saved}");

    app.open_settings();
    let settings_frame = render_screen(&mut app);
    for expected in ["設定", "外観", "言語", "jp · 日本語", "ユーザー指定"] {
        assert!(
            settings_frame.contains(expected),
            "missing `{expected}` in Japanese /settings:\n{settings_frame}"
        );
    }

    let help_text = crate::help::text_in(app.language, &app.commands.entries(), &app.bindings);
    assert!(
        help_text.contains("組み込みコマンド:") && help_text.contains("ショートカットキー:"),
        "expected Japanese /help headers:\n{help_text}"
    );
}

#[test]
fn explicit_english_overrides_korean_device_locale_and_auto_restores_device_detection() {
    let (_dir, mut reloader, mut app, mut themes) = make_fixture();
    app.detected_language = Language::Ko;
    crate::apply_settings(&mut app, reloader.settings(), &mut themes);
    assert_eq!(app.language, Language::Ko);

    app.run_language("en");
    crate::flush_setting_change(&mut app, &mut reloader, &mut themes);
    assert_eq!(app.language_setting, LanguageSetting::Explicit(Language::En));
    assert_eq!(app.language, Language::En);
    app.open_settings();
    let en_frame = render_screen(&mut app);
    assert!(en_frame.contains("en · English"), "{en_frame}");
    assert!(en_frame.contains("user"), "{en_frame}");

    app.run_language("auto");
    crate::flush_setting_change(&mut app, &mut reloader, &mut themes);
    assert_eq!(app.language_setting, LanguageSetting::Auto);
    assert_eq!(app.language, Language::Ko);
    app.open_settings();
    let auto_frame = render_screen(&mut app);
    assert!(auto_frame.contains("auto (ko · 한국어)"), "{auto_frame}");
    assert!(auto_frame.contains("기기 감지"), "{auto_frame}");
}

#[test]
fn cli_language_flag_normalizes_aliases_supports_auto_and_rejects_unknown() {
    let zh = Args::parse(["--language", "cn"].map(str::to_string)).expect("--language cn");
    assert_eq!(zh.language, Some(LanguageSetting::Explicit(Language::Zh)));

    let auto = Args::parse(["--language=auto"].map(str::to_string)).expect("--language=auto");
    assert_eq!(auto.language, Some(LanguageSetting::Auto));

    let err = Args::parse(["--language", "fr"].map(str::to_string)).expect_err("--language fr");
    assert!(err.contains("unsupported language"), "{err}");
}

#[test]
fn ui_english_and_reply_korean_use_separate_state_and_storage() {
    let (dir, mut reloader, mut app, mut themes) = make_fixture();
    app.detected_language = Language::Ko;
    assert!(
        app.run_language("ui en").is_none(),
        "UI changes must never queue a daemon command"
    );
    crate::flush_setting_change(&mut app, &mut reloader, &mut themes);

    let action = app.run_language("reply ko").expect("reply update");
    assert!(matches!(
        action,
        Action::Runtime {command: horon_agent_sdk::RuntimeCommand::Language, arguments} if arguments == ["ko"]
    ));
    assert_eq!(app.language, Language::En);
    assert!(
        app.take_setting_change().is_none(),
        "reply choice must not write tui.toml"
    );
    let saved = std::fs::read_to_string(dir.path().join("home/tui.toml")).unwrap();
    assert!(saved.contains("language = \"en\""), "{saved}");
    app.open_settings();
    assert!(render_screen(&mut app).contains("TUI language"));
}

#[test]
fn agent_locale_env_and_daemon_readback_do_not_seed_ui_language() {
    let (_dir, reloader, mut app, mut themes) = make_fixture();
    app.detected_language = Language::En;
    let sources = reloader.sources().clone();
    let (settings, warnings) = crate::settings::layers::LayerSet::new(&sources)
        .resolve(|key| (key == "HORON_AGENT_LANGUAGE").then(|| "ko".to_string()));
    assert!(warnings.is_empty());
    crate::apply_settings(&mut app, &settings, &mut themes);
    app.show_daemon_settings(crate::settings::DaemonSettings::Loaded(vec![
        crate::settings::DaemonRow {
            key: "language".into(),
            label: "Reply language".into(),
            value: "ko".into(),
            source: horon_agent_sdk::api::SettingSource::Env,
            origin: Some("HORON_AGENT_LANGUAGE".into()),
        },
    ]));
    assert_eq!(app.language_setting, LanguageSetting::Auto);
    assert_eq!(app.language, Language::En);
    assert_eq!(app.daemon_settings.rows()[0].value, "ko");
    let action = app.run_language("reply session ja").expect("session reply update");
    assert!(
        matches!(action, Action::Runtime { command: horon_agent_sdk::RuntimeCommand::Language, arguments }
        if arguments == ["session", "ja"])
    );
    assert_eq!(app.language, Language::En);
}

#[test]
fn choosing_ui_language_offline_never_queues_a_reply_update() {
    let (_dir, mut reloader, mut app, mut themes) = make_fixture();
    app.disconnected = true;
    assert!(app.run_language("reply ko").is_none());
    assert!(app.take_setting_change().is_none());
    assert!(app.run_language("ui ko").is_none());
    crate::flush_setting_change(&mut app, &mut reloader, &mut themes);
    assert_eq!(app.language, Language::Ko);
}
