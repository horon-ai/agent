use super::*;

use std::fs;

use tempfile::TempDir;

/// Point `HORON_HOME` at a fresh directory so the home import root is
/// this test's own sandbox, and restore the previous value on drop.
struct SandboxHome {
    previous: Option<std::ffi::OsString>,
    _dir: TempDir,
}

impl SandboxHome {
    fn new() -> Self {
        let previous = std::env::var_os("HORON_HOME");
        let dir = TempDir::new().expect("sandbox home temp dir");
        crate::env::set_var("HORON_HOME", dir.path());
        Self { previous, _dir: dir }
    }
}

impl Drop for SandboxHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write test file");
}

#[test]
fn context_import_refuses_absolute_path_outside_allowed_roots() {
    let _guard = crate::storage::lock_test_env();
    let _home = SandboxHome::new();
    let project = TempDir::new().expect("project temp dir");
    let outside = TempDir::new().expect("outside temp dir");
    let secret = outside.path().join("secret.md");
    write(&secret, "outside secret\n");
    let agents = format!("keep\n@{}\n", secret.display());

    let expanded = expand_context_imports(&agents, &project.path().join("AGENTS.md"), project.path());

    assert_eq!(expanded, agents);
    assert!(!expanded.contains("outside secret"));
}
