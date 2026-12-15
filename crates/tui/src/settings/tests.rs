//! Tests for layer precedence, merging, reload and save.
//!
//! Every test builds its own temporary tree and passes an explicit environment
//! map, so no test reads the real `$HORON_HOME` or the process environment and
//! the suite stays deterministic when tests run in parallel. Reload tests call
//! `check_now` instead of sleeping.

use std::path::{Path, PathBuf};

use super::*;
use crate::settings::layers::{FileLayerKind, LayerSet};

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("temporary directory"),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn global(&self) -> PathBuf {
        self.root().join("home").join("tui.toml")
    }

    fn project(&self) -> PathBuf {
        self.root().join("work").join(".horon").join("tui.toml")
    }

    fn config(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }

    fn write(&self, path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create the fixture directory");
        }
        std::fs::write(path, text).expect("write the fixture file");
    }

    fn sources(&self) -> Sources {
        Sources {
            global: self.global(),
            project: Some(self.project()),
            configs: Vec::new(),
        }
    }

    fn resolve(&self, sources: &Sources, env: &[(&str, &str)]) -> (Settings, Vec<String>) {
        let mut warnings = Vec::new();
        let mut layers = LayerSet::new(sources);
        layers.refresh(&mut warnings);
        let environment = env
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect::<std::collections::BTreeMap<String, String>>();
        let (settings, resolve_warnings) = layers.resolve(|name: &str| environment.get(name).cloned());
        warnings.extend(resolve_warnings);
        (settings, warnings)
    }
}

#[test]
fn terminal_status_is_a_host_default_below_explicit_settings() {
    let fixture = Fixture::new();
    let sources = fixture.sources();
    let enabled = |vars: &[(&str, &str)]| {
        let (settings, warnings) = fixture.resolve(&sources, vars);
        assert!(warnings.is_empty(), "{warnings:?}");
        settings.boolean("terminal.program_status").unwrap()
    };
    let core = ("HC_TERMINAL_ID", "t1");
    let pane = [
        ("HERDR_ENV", "1"),
        ("HERDR_PANE_ID", "w1:p1"),
        ("HERDR_SOCKET_PATH", "socket"),
    ];
    let orca = ("ORCA_PANE_KEY", "pane-fixture");
    assert!(enabled(&[orca]));
    assert!(!enabled(&[("ORCA_PANE_KEY", " ")]));
    assert!(!enabled(&[("TERM_PROGRAM", "Orca")]));
    assert!(!enabled(&[orca, ("TERM", "dumb")]));
    assert!(!enabled(&[orca, ("HORON_TUI_TERMINAL_PROGRAM_STATUS", "false")]));
    assert!(enabled(&[core]));
    assert!(enabled(&pane));
    assert!(!enabled(&pane[..2]));
    assert!(!enabled(&[("HC_TERMINAL_ID", " ")]));
    assert!(!enabled(&[("TERM_PROGRAM", "ghostty")]));
    assert!(!enabled(&[core, ("TERM", "dumb")]));
    assert!(!enabled(&[core, ("HORON_TUI_TERMINAL_PROGRAM_STATUS", "false")]));
    fixture.write(&fixture.global(), "[terminal]\nprogram_status = false\n");
    assert!(!enabled(&[core]));
    assert!(!enabled(&pane));
    assert!(!enabled(&[orca]));
    assert!(enabled(&[core, ("HORON_TUI_TERMINAL_PROGRAM_STATUS", "true")]));
}

#[test]
fn settings_layers_apply_in_precedence_order() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = \"light\"\n");
    fixture.write(&fixture.project(), "theme = \"dark\"\n");
    let config = fixture.config("extra.toml");
    fixture.write(&config, "theme = \"light\"\n");

    let sources = Sources {
        global: fixture.global(),
        project: Some(fixture.project()),
        configs: vec![config.clone()],
    };
    let (settings, warnings) = fixture.resolve(&sources, &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(settings.text("theme"), Some("light"));
    assert_eq!(
        settings.provenance("theme").map(Provenance::label),
        Some(format!("config {}", config.display()))
    );

    let sources = Sources {
        global: fixture.global(),
        project: Some(fixture.project()),
        configs: Vec::new(),
    };
    let (settings, warnings) = fixture.resolve(&sources, &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(settings.text("theme"), Some("dark"));
    assert_eq!(
        settings.provenance("theme").map(Provenance::label),
        Some(format!("project {}", fixture.project().display()))
    );

    let (settings, warnings) = fixture.resolve(&sources, &[("HORON_TUI_THEME", "light")]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(settings.text("theme"), Some("light"));
    assert_eq!(
        settings.provenance("theme").map(Provenance::label).as_deref(),
        Some("env HORON_TUI_THEME")
    );

    assert_eq!(settings.text("symbols"), Some("unicode"));
    assert_eq!(settings.provenance("symbols"), Some(&Provenance::Default));
}

#[test]
fn settings_tables_deep_merge_and_arrays_replace() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.global(),
        "[statusline]\npreset = \"minimal\"\nleft = [\"model\", \"provider\"]\n",
    );
    fixture.write(
        &fixture.project(),
        "[statusline]\nleft = [\"session\"]\nright = [\"cost\"]\n",
    );
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert!(warnings.is_empty(), "{warnings:?}");

    // The sibling key from the global file survives the project's table.
    assert_eq!(settings.text("statusline.preset"), Some("minimal"));
    // An array is replaced whole, not appended to.
    assert_eq!(settings.list("statusline.left"), Some(&["session".to_string()][..]));
    assert_eq!(settings.list("statusline.right"), Some(&["cost".to_string()][..]));
    assert_eq!(
        settings.provenance("statusline.left"),
        Some(&Provenance::File {
            layer: FileLayerKind::Project,
            path: fixture.project(),
        })
    );
    assert_eq!(
        settings.provenance("statusline.preset"),
        Some(&Provenance::File {
            layer: FileLayerKind::Global,
            path: fixture.global(),
        })
    );
}

#[test]
fn settings_env_override_files_and_parse_shapes() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "statusline.left = [\"model\"]\n");
    let (settings, warnings) = fixture.resolve(
        &fixture.sources(),
        &[
            ("HORON_TUI_STATUSLINE_LEFT", "model, cost"),
            ("HORON_TUI_EDITOR_SUBMIT_ON_ENTER", "off"),
            ("HORON_TUI_SYMBOLS", "emoji"),
        ],
    );
    assert_eq!(
        settings.list("statusline.left"),
        Some(&["model".to_string(), "cost".to_string()][..])
    );
    assert_eq!(settings.boolean("editor.submit_on_enter"), Some(false));
    assert_eq!(
        settings.provenance("statusline.left").map(Provenance::label).as_deref(),
        Some("env HORON_TUI_STATUSLINE_LEFT")
    );

    // An enum value outside the registry is refused, and the file value stays.
    assert_eq!(settings.text("symbols"), Some("unicode"));
    assert_eq!(settings.provenance("symbols"), Some(&Provenance::Default));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("HORON_TUI_SYMBOLS"), "{warnings:?}");
    assert!(warnings[0].contains("emoji"), "{warnings:?}");
}

#[test]
fn settings_mouse_scroll_is_on_until_a_layer_turns_it_off() {
    let fixture = Fixture::new();
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    // The wheel is the gesture people reach for first, so it belongs to the
    // transcript by default: a terminal that never sees the wheel leaves the
    // alternate screen with nothing the user can scroll with a trackpad. A
    // reader who wants the terminal's own selection turns it off here.
    assert_eq!(settings.boolean("transcript.mouse_scroll"), Some(true));

    fixture.write(&fixture.global(), "[transcript]\nmouse_scroll = false\n");
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(settings.boolean("transcript.mouse_scroll"), Some(false));

    let (settings, _) = fixture.resolve(&fixture.sources(), &[("HORON_TUI_TRANSCRIPT_MOUSE_SCROLL", "off")]);
    assert_eq!(settings.boolean("transcript.mouse_scroll"), Some(false));
    assert_eq!(
        settings
            .provenance("transcript.mouse_scroll")
            .map(Provenance::label)
            .as_deref(),
        Some("env HORON_TUI_TRANSCRIPT_MOUSE_SCROLL")
    );
}

#[test]
fn settings_title_state_is_off_until_a_layer_turns_it_on() {
    let fixture = Fixture::new();
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    // A window named after its session is what every existing setup sees; the
    // turn state is a decoration a reader asks for, so it stays off by default.
    assert_eq!(settings.boolean("title.state"), Some(false));

    fixture.write(&fixture.global(), "[title]\nstate = true\n");
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(settings.boolean("title.state"), Some(true));

    let (settings, _) = fixture.resolve(&fixture.sources(), &[("HORON_TUI_TITLE_STATE", "off")]);
    assert_eq!(settings.boolean("title.state"), Some(false));
    assert_eq!(
        settings.provenance("title.state").map(Provenance::label).as_deref(),
        Some("env HORON_TUI_TITLE_STATE")
    );
}

#[test]
fn settings_unknown_key_warns_and_is_ignored() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.global(),
        "theme = \"light\"\nbogus = 1\n\n[statusline]\nbogus_group = \"x\"\n",
    );
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert_eq!(settings.text("theme"), Some("light"));
    assert_eq!(settings.get("bogus"), None);
    assert_eq!(settings.get("statusline.bogus_group"), None);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings.iter().all(|warning| warning.contains("bogus")), "{warnings:?}");
    assert!(
        warnings
            .iter()
            .all(|warning| warning.contains(fixture.global().display().to_string().as_str())),
        "{warnings:?}"
    );
}

#[test]
fn settings_type_mismatch_warns_and_keeps_lower_value() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "[editor]\nsubmit_on_enter = \"yes\"\n");
    let (settings, warnings) = fixture.resolve(&fixture.sources(), &[]);
    assert_eq!(settings.boolean("editor.submit_on_enter"), Some(true));
    assert_eq!(
        settings.provenance("editor.submit_on_enter"),
        Some(&Provenance::Default)
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("editor.submit_on_enter"), "{warnings:?}");
    assert!(warnings[0].contains("a boolean"), "{warnings:?}");
}

#[test]
fn settings_broken_layer_keeps_last_good_value() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = \"light\"\n");
    let mut reloader = Reloader::new(fixture.sources());
    assert!(reloader.warnings().is_empty(), "{:?}", reloader.warnings());
    assert_eq!(reloader.settings().text("theme"), Some("light"));

    // A file that stops parsing keeps its last good table and reports once.
    fixture.write(&fixture.global(), "theme = [\"light\"\n");
    let reload = reloader.check_now().expect("the file changed");
    assert_eq!(reload.warnings.len(), 1, "{:?}", reload.warnings);
    assert!(reload.warnings[0].contains("cannot parse"), "{:?}", reload.warnings);
    assert_eq!(reloader.settings().text("theme"), Some("light"));
    assert_eq!(
        reloader.settings().provenance("theme").map(Provenance::label),
        Some(format!("global {}", fixture.global().display()))
    );

    // Another layer keeps updating while this one is broken.
    fixture.write(&fixture.project(), "symbols = \"ascii\"\n");
    let reload = reloader.check_now().expect("the project file appeared");
    assert_eq!(reload.warnings.len(), 1, "{:?}", reload.warnings);
    assert_eq!(reloader.settings().text("symbols"), Some("ascii"));
    assert_eq!(reloader.settings().text("theme"), Some("light"));

    // Fixing the file takes effect again and clears the warning.
    fixture.write(&fixture.global(), "theme = \"dark\"\n");
    let reload = reloader.check_now().expect("the file changed again");
    assert!(reload.warnings.is_empty(), "{:?}", reload.warnings);
    assert_eq!(reloader.settings().text("theme"), Some("dark"));
}

#[test]
fn settings_reload_applies_a_modified_file() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = \"dark\"\n");
    let mut reloader = Reloader::with_interval(fixture.sources(), std::time::Duration::from_secs(1));
    // Constructing the reloader just read the files; the interval has not
    // elapsed, so a tick does no work.
    assert!(reloader.tick().is_none());
    assert_eq!(reloader.settings().text("theme"), Some("dark"));

    fixture.write(&fixture.global(), "theme = \"light\"\n");
    let reload = reloader.check_now().expect("the mtime changed");
    assert!(reload.warnings.is_empty(), "{:?}", reload.warnings);
    assert_eq!(reload.settings.text("theme"), Some("light"));
    assert_eq!(reloader.settings().text("theme"), Some("light"));
    assert!(reloader.check_now().is_none(), "nothing changed since the reload");
}

#[test]
fn settings_save_global_preserves_other_keys_and_external_edits() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.global(),
        "theme = \"light\"\nsymbols = \"ascii\"\n\n[statusline]\npreset = \"custom\"\n",
    );
    let sources = fixture.sources();

    save_global(&sources, "theme", &SettingValue::Str("dark".to_string())).expect("save the global theme");
    let table: toml::Table = toml::from_str(&std::fs::read_to_string(fixture.global()).expect("read the saved file"))
        .expect("the saved file parses");
    assert_eq!(table.get("theme").and_then(|value| value.as_str()), Some("dark"));
    assert_eq!(table.get("symbols").and_then(|value| value.as_str()), Some("ascii"));
    assert_eq!(
        table
            .get("statusline")
            .and_then(|value| value.get("preset"))
            .and_then(|value| value.as_str()),
        Some("custom")
    );

    // An edit made outside the client between two saves survives the next one.
    fixture.write(
        &fixture.global(),
        "theme = \"dark\"\nsymbols = \"ascii\"\n\n[statusline]\npreset = \"custom\"\nright = [\"cost\"]\n",
    );
    save_global(&sources, "statusline.preset", &SettingValue::Str("minimal".to_string())).expect("save the nested key");
    let table: toml::Table = toml::from_str(&std::fs::read_to_string(fixture.global()).expect("read the saved file"))
        .expect("the saved file parses");
    assert_eq!(
        table
            .get("statusline")
            .and_then(|value| value.get("preset"))
            .and_then(|value| value.as_str()),
        Some("minimal")
    );
    assert_eq!(
        table
            .get("statusline")
            .and_then(|value| value.get("right"))
            .and_then(|value| value.as_array())
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(table.get("theme").and_then(|value| value.as_str()), Some("dark"));
}

#[test]
fn settings_save_creates_a_missing_file_and_nested_table() {
    let fixture = Fixture::new();
    let sources = fixture.sources();
    save_global(
        &sources,
        "statusline.left",
        &SettingValue::List(vec!["model".to_string(), "cost".to_string()]),
    )
    .expect("create the global file");
    let reloader = Reloader::new(sources);
    assert!(reloader.warnings().is_empty(), "{:?}", reloader.warnings());
    assert_eq!(
        reloader.settings().list("statusline.left"),
        Some(&["model".to_string(), "cost".to_string()][..])
    );
}

#[test]
fn settings_save_refuses_unknown_keys_and_bad_types() {
    let fixture = Fixture::new();
    let sources = fixture.sources();
    assert!(save_global(&sources, "not_a_key", &SettingValue::Bool(true)).is_err());
    // `theme` names a file, so any string is accepted; only the type is checked.
    assert!(save_global(&sources, "theme", &SettingValue::Bool(true)).is_err());
    assert!(save_global(&sources, "symbols", &SettingValue::Bool(true)).is_err());
    assert!(!fixture.global().exists(), "a refused save must not create the file");
}

#[test]
fn settings_save_refuses_to_overwrite_a_broken_file() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = [\n");
    let sources = fixture.sources();
    assert!(save_global(&sources, "theme", &SettingValue::Str("dark".to_string())).is_err());
    assert_eq!(
        std::fs::read_to_string(fixture.global()).expect("the file is untouched"),
        "theme = [\n"
    );
}

#[test]
fn settings_save_keeps_comments_and_layout() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.global(),
        "# my settings\n\
         theme = \"light\" # pick one\n\
         \n\
         [statusline]\n\
         # left group\n\
         preset = \"custom\"\n",
    );
    let sources = fixture.sources();

    save_global(&sources, "statusline.preset", &SettingValue::Str("minimal".to_string())).expect("save a nested key");
    let saved = std::fs::read_to_string(fixture.global()).expect("read the saved file");
    assert!(saved.contains("# my settings"), "the file comment was lost:\n{saved}");
    assert!(saved.contains("# pick one"), "the value comment was lost:\n{saved}");
    assert!(saved.contains("# left group"), "the group comment was lost:\n{saved}");
    assert!(
        saved.contains("preset = \"minimal\""),
        "the new value is missing:\n{saved}"
    );
    assert!(saved.contains("theme = \"light\""), "the other key changed:\n{saved}");

    let table: toml::Table = toml::from_str(&saved).expect("the saved file parses");
    assert_eq!(
        table
            .get("statusline")
            .and_then(|value| value.get("preset"))
            .and_then(|value| value.as_str()),
        Some("minimal")
    );

    // A key with a trailing comment keeps the comment on the same line as the
    // new value: the decoration is carried over, not the whole line.
    save_global(&sources, "theme", &SettingValue::Str("dark".to_string())).expect("save the commented key");
    let saved = std::fs::read_to_string(fixture.global()).expect("read the saved file");
    assert!(
        saved.lines().any(|line| line.trim() == "theme = \"dark\" # pick one"),
        "the trailing comment did not stay with the new value:\n{saved}"
    );
}

#[test]
fn settings_save_reports_a_scalar_where_a_table_is_needed() {
    // `statusline` holds a string, so the dotted key below it has nowhere to
    // go. The save refuses and names the key it stopped at.
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "statusline = \"custom\"\n");
    let sources = fixture.sources();
    let failure = match save_global(&sources, "statusline.preset", &SettingValue::Str("minimal".to_string())) {
        Ok(()) => panic!("a scalar cannot hold a nested key"),
        Err(failure) => failure,
    };
    let expected = format!(
        "`statusline` in {} is not a table; refusing to change `statusline.preset`",
        fixture.global().display()
    );
    assert_eq!(failure, expected);
    assert_eq!(
        std::fs::read_to_string(fixture.global()).expect("the file is untouched"),
        "statusline = \"custom\"\n"
    );
}

#[test]
fn settings_save_leaves_no_temporary_file() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = \"light\"\n");
    let sources = fixture.sources();
    save_global(&sources, "theme", &SettingValue::Str("dark".to_string())).expect("save the theme");

    let temp = fixture
        .global()
        .parent()
        .unwrap_or(fixture.root())
        .join(format!(".tui.toml.{}.tmp", std::process::id()));
    assert!(
        !temp.exists(),
        "the temporary file survived the save: {}",
        temp.display()
    );
}

#[test]
fn settings_save_reports_a_failed_replace_and_removes_its_temporary_file() {
    let fixture = Fixture::new();
    // Renaming a file onto a directory fails; the error must name the target
    // and the temporary file must not be left behind.
    let target = fixture.root().join("blocked");
    std::fs::create_dir_all(&target).expect("blocking directory");
    let failure = match super::layers::write_atomic(&target, "theme = \"dark\"\n") {
        Ok(()) => panic!("a write onto a directory must fail"),
        Err(failure) => failure,
    };
    assert!(failure.contains("cannot replace"), "unhelpful error: {failure}");
    let temp = fixture.root().join(format!(".blocked.{}.tmp", std::process::id()));
    assert!(
        !temp.exists(),
        "the temporary file survived the failure: {}",
        temp.display()
    );
}

#[test]
fn settings_save_does_not_reload_again_on_the_next_tick() {
    let fixture = Fixture::new();
    fixture.write(&fixture.global(), "theme = \"light\"\n");
    // A zero interval makes every `tick` check, so a stale stamp shows up
    // immediately instead of after a second.
    let mut reloader = Reloader::with_interval(fixture.sources(), std::time::Duration::ZERO);
    reloader
        .save_global("theme", &SettingValue::Str("dark".to_string()))
        .expect("save the theme");
    assert!(
        reloader.tick().is_none(),
        "the tick after a save reloaded the file the save had just written"
    );
    assert_eq!(reloader.settings().text("theme"), Some("dark"));
}

#[test]
fn settings_defaults_cover_the_registry() {
    let settings = Settings::defaults();
    for setting in REGISTRY {
        let entry = settings.get(setting.id).expect("every declared key has a default");
        assert_eq!(entry.provenance, Provenance::Default, "{}", setting.id);
        assert!(
            setting.accepts(&entry.value),
            "{} default has the declared shape",
            setting.id
        );
    }
    assert_eq!(settings.iter().count(), REGISTRY.len());
}

#[test]
fn a_daemon_row_names_the_layer_that_supplied_its_value() {
    let row = |source, origin: Option<&str>| DaemonRow {
        key: "tools.profile".into(),
        label: "Tool profile".into(),
        value: "full".into(),
        source,
        origin: origin.map(str::to_string),
    };
    assert_eq!(
        row(horon_agent_sdk::api::SettingSource::Cli, Some("--tool-profile")).source_label(),
        "cli --tool-profile",
        "a flag is named as the user typed it, not as the variable it becomes"
    );
    assert_eq!(
        row(
            horon_agent_sdk::api::SettingSource::Env,
            Some("HORON_AGENT_TOOL_PROFILE")
        )
        .source_label(),
        "env HORON_AGENT_TOOL_PROFILE"
    );
    assert_eq!(
        row(horon_agent_sdk::api::SettingSource::Default, None).source_label(),
        "daemon default"
    );
}

#[test]
fn a_daemon_read_that_failed_reports_no_rows_and_no_reading_state() {
    let failed = DaemonSettings::Failed("broken pipe".into());
    assert!(failed.rows().is_empty(), "a failed read has no rows to show");
    assert_ne!(
        failed.notice(),
        DaemonSettings::Unknown.notice(),
        "a finished read must not read as one still in flight"
    );
}
