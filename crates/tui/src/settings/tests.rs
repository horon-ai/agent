//! Tests for layer precedence, merging, reload and save.
//!
//! Every test builds its own temporary tree and passes an explicit environment
//! map, so no test reads the real `$HORON_HOME` or the process environment and
//! the suite stays deterministic when tests run in parallel. Reload tests call
//! `check_now` instead of sleeping.

use std::path::{Path, PathBuf};

use super::*;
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
