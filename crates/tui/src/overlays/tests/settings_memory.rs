//! Settings detail, memory tuning and edit compatibility regressions.

use super::*;

#[test]
fn overlays_inspect_local_metadata_without_writing_and_restore_the_filter() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = \"light\"\n");
    let reloader = fixture.reloader();
    let (mut app, _themes) = fixture.app(&reloader);
    open(&mut app);

    search(&mut app, "horon_tui_theme");
    press(&mut app, KeyCode::Enter);
    assert_eq!(listed(&app), vec!["theme"]);
    press(&mut app, KeyCode::F(1));
    let text = buffer_text(&draw_screen(&mut app, 100, 35));
    for expected in [
        "Effective: light",
        "Default: dark",
        "Source: global",
        "Environment: HORON_TUI_THEME",
    ] {
        assert!(text.contains(expected), "expected {expected}: {text}");
    }
    press(&mut app, KeyCode::Enter);
    assert!(app.take_setting_change().is_none());
    press(&mut app, KeyCode::Esc);
    assert_eq!(listed(&app), vec!["theme"]);
    press(&mut app, KeyCode::Enter);
    assert!(overlay(&app).is_editing());
    assert_eq!(
        std::fs::read_to_string(fixture.global()).expect("config"),
        "theme = \"light\"\n"
    );
}

#[test]
fn overlays_inspect_daemon_values_read_only_without_filling_in_defaults() {
    use horon_agent_sdk::api::SettingSource;
    let fixture = Fixture::new();
    let reloader = fixture.reloader();
    let (mut app, _themes) = fixture.app(&reloader);
    open(&mut app);
    app.show_daemon_settings(crate::settings::DaemonSettings::Loaded(vec![
        crate::settings::DaemonRow {
            key: "provider.stream_idle_timeout_secs".into(),
            label: "Stream idle timeout".into(),
            value: "180".into(),
            source: SettingSource::Cli,
            origin: Some("--stream-idle-timeout".into()),
        },
    ]));
    assert!(app.overlay.as_mut().expect("overlay").select_tab("Daemon"));
    press(&mut app, KeyCode::F(1));
    let text = buffer_text(&draw_screen(&mut app, 100, 28));
    assert!(text.contains("provider.stream_idle_timeout_secs"), "{text}");
    assert!(text.contains("Effective: 180"), "{text}");
    assert!(text.contains("Source: cli --stream-idle-timeout"), "{text}");
    assert!(!text.contains("Default:"), "{text}");
    assert!(!text.contains("Edits save to:"), "{text}");
    press(&mut app, KeyCode::Enter);
    assert!(app.take_setting_change().is_none());
    press(&mut app, KeyCode::Esc);
    assert_eq!(overlay(&app).tab_name(), Some("Daemon"));
}

#[test]
fn overlays_empty_filter_and_narrow_inspector_keep_navigation_usable() {
    let fixture = Fixture::new();
    let reloader = fixture.reloader();
    let (mut app, _themes) = fixture.app(&reloader);
    open(&mut app);
    search(&mut app, "nothing_can_match_this_name");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::F(1));
    assert!(buffer_text(&draw_screen(&mut app, 100, 25)).contains("nothing matches"));
    press(&mut app, KeyCode::Esc);
    select(&mut app, "theme");
    press(&mut app, KeyCode::F(1));
    press(&mut app, KeyCode::End);
    assert!(buffer_text(&draw_screen(&mut app, 28, 13)).contains("Esc back"));
    press(&mut app, KeyCode::Home);
    assert!(buffer_text(&draw_screen(&mut app, 28, 13)).contains("Colour theme"));
    press(&mut app, KeyCode::Esc);
    assert_eq!(overlay(&app).selected().map(|row| row.id), Some("theme"));
}

#[test]
fn memory_controls_show_all_backend_groups_and_korean_effective_details() {
    use horon_agent_sdk::api::{EffectiveSetting, SettingSource};
    use horon_agent_sdk::{MEMORY_SETTINGS, MemorySettingKind};
    use horon_agent_tool_types::Language;
    let fixture = Fixture::new();
    let reloader = fixture.reloader();
    let (mut app, _themes) = fixture.app(&reloader);
    open(&mut app);
    app.show_daemon_settings(crate::settings::DaemonSettings::from(
        MEMORY_SETTINGS
            .iter()
            .map(|spec| {
                let value = match spec.kind {
                    MemorySettingKind::Bool { default } => default.to_string(),
                    MemorySettingKind::Integer { default, .. } => default.to_string(),
                };
                EffectiveSetting {
                    key: spec.key.into(),
                    label: spec.label.into(),
                    value: if spec.key == "mnemopi.recall_limit" {
                        "12".into()
                    } else {
                        value
                    },
                    source: if spec.key == "mnemopi.recall_limit" {
                        SettingSource::Env
                    } else {
                        SettingSource::Default
                    },
                    origin: (spec.key == "mnemopi.recall_limit").then(|| "MNEMOPI_RECALL_LIMIT".into()),
                }
            })
            .collect::<Vec<_>>(),
    ));
    let pane = app.overlay.as_mut().expect("overlay");
    assert!(pane.select_tab("Memory"));
    let groups = pane
        .rows()
        .iter()
        .map(|row| row.spec.ui.group)
        .collect::<std::collections::HashSet<_>>();
    assert!(
        ["Sharpshooter", "Mnemopi", "Local", "Hindsight", "Wiki", "Shared"]
            .iter()
            .all(|group| groups.contains(group))
    );
    pane.set_language(Language::Ko, Language::Ko);
    search(&mut app, "MNEMOPI_RECALL_LIMIT");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::F(1));
    let text = buffer_text(&draw_screen(&mut app, 100, 29));
    for expected in [
        "mnemopi.recall_limit",
        "MNEMOPI_RECALL_LIMIT",
        "1–200",
        "12",
        "config.toml",
    ] {
        assert!(text.contains(expected), "missing {expected} in {text}");
    }
    assert!(app.take_setting_change().is_none());
    press(&mut app, KeyCode::Esc);
    assert_eq!(listed(&app), vec!["mnemopi.recall_limit"]);
}

#[test]
fn memory_controls_old_daemon_and_unchanged_effective_value_are_read_only() {
    use horon_agent_sdk::api::{EffectiveSetting, SettingSource};
    let fixture = Fixture::new();
    let reloader = fixture.reloader();
    let (mut app, _themes) = fixture.app(&reloader);
    open(&mut app);
    let row = |key: &str, value: &str| EffectiveSetting {
        key: key.into(),
        label: key.into(),
        value: value.into(),
        source: SettingSource::Env,
        origin: None,
    };
    app.show_daemon_settings(crate::settings::DaemonSettings::from(vec![row(
        "autolearn.enabled",
        "true",
    )]));
    select(&mut app, "autolearn.enabled");
    assert!(app.on_key(key(KeyCode::Enter)).is_none());
    assert!(!overlay(&app).is_editing());
    assert!(buffer_text(&draw_screen(&mut app, 100, 24)).contains("does not support editing"));

    app.show_daemon_settings(crate::settings::DaemonSettings::from(vec![
        row("autolearn.enabled", "true"),
        row("mnemopi.recall_limit", "12"),
    ]));
    select(&mut app, "autolearn.enabled");
    press(&mut app, KeyCode::Enter);
    assert!(overlay(&app).is_editing());
    assert!(
        app.on_key(key(KeyCode::Enter)).is_none(),
        "unchanged effective value must not be saved globally"
    );
    assert!(app.take_setting_change().is_none());
}

#[test]
fn memory_controls_keep_the_edited_key_across_localized_reranking() {
    use horon_agent_sdk::api::{EffectiveSetting, SettingSource};
    use horon_agent_tool_types::Language;
    let fixture = Fixture::new();
    let reloader = fixture.reloader();
    let (mut app, _themes) = fixture.app(&reloader);
    open(&mut app);
    let rows = [
        ("mnemopi.recall_limit", "12"),
        ("agents.memory_consolidation_min_new", "20"),
        ("agents.memory_consolidation_summary_bytes", "4096"),
    ]
    .into_iter()
    .map(|(key, value)| EffectiveSetting {
        key: key.into(),
        label: key.into(),
        value: value.into(),
        source: SettingSource::Default,
        origin: None,
    })
    .collect::<Vec<_>>();
    app.show_daemon_settings(crate::settings::DaemonSettings::from(rows));
    search(&mut app, "wiki");
    press(&mut app, KeyCode::Enter);
    assert_eq!(
        overlay(&app).selected().map(|row| row.id),
        Some("agents.memory_consolidation_min_new")
    );
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Char('1'));
    app.overlay.as_mut().unwrap().set_language(Language::Ko, Language::Ko);
    assert!(
        matches!(app.on_key(key(KeyCode::Enter)), Some(crate::app::Action::Runtime {
        command: horon_agent_sdk::RuntimeCommand::Memory, arguments,
    }) if arguments == ["config", "set", "agents.memory_consolidation_min_new", "21"])
    );
}
