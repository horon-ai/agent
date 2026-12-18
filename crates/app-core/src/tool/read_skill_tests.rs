//! `skill://` reads: body, files, selectors, namespaces, and every way out of
//! the skill directory refused.

use super::super::ReadTool;
use crate::tool::{Tool, ToolContext, ToolExecutionMode};
use serde_json::json;
use std::path::{Path, PathBuf};
/// A workspace with project skills under an isolated `HORON_HOME`, so
/// the global registry never reads the real `~/.horon`.
struct Fixture {
    _lock: std::sync::MutexGuard<'static, ()>,
    _home: tempfile::TempDir,
    workspace: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
}

impl Fixture {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let previous_home = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::invalidate_config_cache();
        Self {
            _lock: lock,
            _home: home,
            workspace: tempfile::tempdir().expect("workspace"),
            previous_home,
        }
    }

    /// Write a project skill and return its directory.
    fn skill(&self, name: &str, body: &str) -> PathBuf {
        let dir = self.workspace.path().join(".horon/skills").join(name);
        std::fs::create_dir_all(&dir).expect("skill dir");
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Test skill {name}\n---\n\n{body}\n"),
        )
        .expect("write skill");
        dir
    }

    fn ctx(&self, session_id: &str) -> ToolContext {
        ToolContext {
            session_id: session_id.to_string(),
            message_id: "skill-message".to_string(),
            tool_call_id: "skill-call".to_string(),
            working_dir: Some(self.workspace.path().to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    async fn read(&self, file_path: &str) -> anyhow::Result<String> {
        let output = ReadTool::new()
            .execute(json!({ "file_path": file_path }), self.ctx("skill-read-session"))
            .await?;
        Ok(output.output)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(path, text).expect("write");
}

#[tokio::test]
async fn a_dot_dot_path_is_refused() {
    let fixture = Fixture::new();
    fixture.skill("qa-skill", "Body.");
    write(&fixture.workspace.path().join("secret.txt"), "top secret\n");
    let error = fixture
        .read("skill://qa-skill/../../../secret.txt")
        .await
        .expect_err("escape refused");
    assert!(
        error
            .to_string()
            .contains("skill:// path resolves outside the skill directory"),
        "{error}"
    );
    let error = fixture
        .read("skill://qa-skill/../../../../../../../../etc/passwd")
        .await
        .expect_err("absolute escape refused");
    assert!(!error.to_string().contains("root:"), "{error}");
}
