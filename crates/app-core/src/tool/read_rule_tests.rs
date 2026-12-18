//! `rule://` reads: frontmatter-stripped body, explicit selectors, session role
//! visibility, dedupe against glob attachment, and invalid/disabled refusals.

use crate::tool::read::ReadTool;
use crate::tool::{Tool, ToolContext, ToolExecutionMode, ToolOutput};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Isolated workspace and `HORON_HOME` so global/user rule discovery never
/// touches the developer's `~/.horon` or `~/.agents`.
struct Fixture {
    _lock: std::sync::MutexGuard<'static, ()>,
    _home: tempfile::TempDir,
    workspace: tempfile::TempDir,
    previous_home: Option<OsString>,
    previous_no_rules: Option<OsString>,
    previous_rules_allow: Option<OsString>,
}

impl Fixture {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let previous_home = std::env::var_os("HORON_HOME");
        let previous_no_rules = std::env::var_os(horon_agent_base::prompt::NO_RULES_ENV);
        let previous_rules_allow = std::env::var_os(horon_agent_base::rules::RULES_ALLOW_ENV);
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::remove_var(horon_agent_base::prompt::NO_RULES_ENV);
        crate::env::remove_var(horon_agent_base::rules::RULES_ALLOW_ENV);
        crate::config::invalidate_config_cache();
        Self {
            _lock: lock,
            _home: home,
            workspace: tempfile::tempdir().expect("workspace"),
            previous_home,
            previous_no_rules,
            previous_rules_allow,
        }
    }

    fn rule(&self, name: &str, frontmatter: &str, body: &str) -> PathBuf {
        let path = self.workspace.path().join(".horon/rules").join(format!("{name}.md"));
        write_text(&path, &format!("---\n{frontmatter}\n---\n\n{body}\n"));
        path
    }

    fn ctx(&self, session_id: &str) -> ToolContext {
        ToolContext {
            session_id: session_id.to_string(),
            message_id: "rule-message".to_string(),
            tool_call_id: "rule-call".to_string(),
            working_dir: Some(self.workspace.path().to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    async fn read(&self, session_id: &str, input: Value) -> anyhow::Result<ToolOutput> {
        ReadTool::new().execute(input, self.ctx(session_id)).await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        restore_env("HORON_HOME", self.previous_home.take());
        restore_env(horon_agent_base::prompt::NO_RULES_ENV, self.previous_no_rules.take());
        restore_env(
            horon_agent_base::rules::RULES_ALLOW_ENV,
            self.previous_rules_allow.take(),
        );
        crate::config::invalidate_config_cache();
    }
}

fn restore_env(key: &str, previous: Option<OsString>) {
    match previous {
        Some(value) => crate::env::set_var(key, value),
        None => crate::env::remove_var(key),
    }
}

fn write_text(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(path, text).expect("write");
}

#[tokio::test]
async fn reads_rule_body_without_frontmatter_and_pages_explicit_ranges() {
    let fixture = Fixture::new();
    let lines: String = (1..=12).map(|n| format!("Rule line {n:02}\n")).collect();
    let path = fixture.rule("rust-style", "description: Rust style guide", lines.trim_end());

    let raw = fixture
        .read("rule-read-raw-1", json!({ "file_path": "rule://rust-style" }))
        .await
        .expect("read rule");
    assert_eq!(raw.title.as_deref(), Some("rule://rust-style"));
    assert!(
        raw.output.starts_with(&format!(
            "## Rule: rust-style\nSource: {}\n\nRule line 01\n",
            path.display()
        )),
        "output={:?}",
        raw.output
    );
    assert!(raw.output.contains("Rule line 12"), "output={:?}", raw.output);
    assert!(
        !raw.output.contains("description: Rust style guide"),
        "frontmatter must be stripped: {:?}",
        raw.output
    );

    let upper = fixture
        .read("rule-read-raw-2", json!({ "file_path": "RULE://rust-style" }))
        .await
        .expect("case-insensitive scheme");
    assert_eq!(upper.title.as_deref(), Some("RULE://rust-style"));
    assert_eq!(upper.output, raw.output);

    let selected = fixture
        .read("rule-read-sel", json!({ "file_path": "rule://rust-style:1-2" }))
        .await
        .expect("selector range");
    assert!(
        selected.output.contains("1\tRule line 01") && selected.output.contains("2\tRule line 02"),
        "selector output should carry line numbers: {:?}",
        selected.output
    );
    assert!(
        !selected.output.contains("Rule line 12"),
        "selector must page instead of dumping whole body: {:?}",
        selected.output
    );

    let ranged = fixture
        .read(
            "rule-read-range",
            json!({ "file_path": "rule://rust-style", "start_line": 3, "limit": 2 }),
        )
        .await
        .expect("explicit start_line/limit");
    assert!(
        ranged.output.contains("3\tRule line 03") && ranged.output.contains("4\tRule line 04"),
        "ranged output={:?}",
        ranged.output
    );
    assert!(
        !ranged.output.contains("Rule line 02") && !ranged.output.contains("Rule line 05"),
        "ranged output={:?}",
        ranged.output
    );
}
