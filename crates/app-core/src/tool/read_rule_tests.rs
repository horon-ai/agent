//! `rule://` reads: frontmatter-stripped body, explicit selectors, session role
//! visibility, dedupe against glob attachment, and invalid/disabled refusals.

use crate::tool::read::ReadTool;
use crate::tool::write::WriteTool;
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

#[tokio::test]
async fn filters_rules_by_registered_session_role() {
    let fixture = Fixture::new();
    fixture.rule(
        "main-only",
        "agents: [main]\ndescription: Main session rule",
        "Coordinator rule body.",
    );
    fixture.rule(
        "sub-only",
        "agents: [sub]\ndescription: Subagent session rule",
        "Subagent rule body.",
    );

    let main_session = "rule-role-main-401";
    let sub_session = "rule-role-sub-402";
    horon_agent_base::rules::register_session_role(main_session, false);
    horon_agent_base::rules::register_session_role(sub_session, true);

    let main_ok = fixture
        .read(main_session, json!({ "file_path": "rule://main-only" }))
        .await
        .expect("main reads main-only");
    assert!(
        main_ok.output.contains("Coordinator rule body."),
        "{:?}",
        main_ok.output
    );

    let main_refused = fixture
        .read(main_session, json!({ "file_path": "rule://sub-only" }))
        .await
        .expect_err("main cannot read sub-only")
        .to_string();
    assert_eq!(
        main_refused,
        "rule:// names no active rule: sub-only. Available: main-only"
    );

    let sub_ok = fixture
        .read(sub_session, json!({ "file_path": "rule://sub-only" }))
        .await
        .expect("sub reads sub-only");
    assert!(sub_ok.output.contains("Subagent rule body."), "{:?}", sub_ok.output);

    let sub_refused = fixture
        .read(sub_session, json!({ "file_path": "rule://main-only" }))
        .await
        .expect_err("sub cannot read main-only")
        .to_string();
    assert_eq!(
        sub_refused,
        "rule:// names no active rule: main-only. Available: sub-only"
    );
}

#[tokio::test]
async fn reading_rule_uri_suppresses_duplicate_glob_attachment_in_same_session() {
    let fixture = Fixture::new();
    fixture.rule(
        "api-contract",
        "description: Rust API contract\nglobs:\n  - src/**/*.rs",
        "API-CONTRACT-MARKER-91c4",
    );
    write_text(&fixture.workspace.path().join("src/lib.rs"), "pub fn entry() {}\n");

    let primed_session = "rule-dedupe-primed-403";
    let direct = fixture
        .read(primed_session, json!({ "file_path": "rule://api-contract" }))
        .await
        .expect("read rule://api-contract");
    assert!(direct.output.contains("API-CONTRACT-MARKER-91c4"));

    let after_read = fixture
        .read(primed_session, json!({ "file_path": "src/lib.rs" }))
        .await
        .expect("read matching file");
    assert!(
        !after_read.output.contains("API-CONTRACT-MARKER-91c4") && !after_read.output.contains("<project-rule"),
        "rule already read via rule:// must not attach again: {:?}",
        after_read.output
    );

    let after_write = WriteTool::new()
        .execute(
            json!({ "file_path": "src/extra.rs", "content": "pub fn extra() {}\n" }),
            fixture.ctx(primed_session),
        )
        .await
        .expect("write matching file");
    assert!(
        !after_write.output.contains("API-CONTRACT-MARKER-91c4"),
        "write in primed session must also skip duplicate rule: {:?}",
        after_write.output
    );

    let fresh_session = "rule-dedupe-fresh-404";
    let first_touch = WriteTool::new()
        .execute(
            json!({ "file_path": "src/fresh.rs", "content": "pub fn fresh() {}\n" }),
            fixture.ctx(fresh_session),
        )
        .await
        .expect("first touch in fresh session");
    assert!(
        first_touch
            .output
            .contains("<project-rule path=\"rule://api-contract\">\nAPI-CONTRACT-MARKER-91c4\n</project-rule>"),
        "fresh session gets project-rule on first glob touch: {:?}",
        first_touch.output
    );

    let second_touch = fixture
        .read(fresh_session, json!({ "file_path": "src/lib.rs" }))
        .await
        .expect("second touch in fresh session");
    assert!(
        !second_touch.output.contains("API-CONTRACT-MARKER-91c4"),
        "second touch in fresh session must not duplicate project-rule: {:?}",
        second_touch.output
    );
}

#[tokio::test]
async fn refuses_empty_unknown_subpath_and_disabled_rule_uris() {
    let fixture = Fixture::new();
    fixture.rule("zeta", "description: Zeta rule", "Zeta body.");
    fixture.rule("alpha", "description: Alpha rule", "Alpha body.");
    write_text(&fixture.workspace.path().join("secret.txt"), "TOP-SECRET\n");

    let empty_err = fixture
        .read("rule-err-empty-405", json!({ "file_path": "rule://" }))
        .await
        .expect_err("empty rule://")
        .to_string();
    println!("QA empty rule:// -> {empty_err}");
    assert_eq!(empty_err, "rule:// needs a rule name, as in rule://<name>");

    let missing_err = fixture
        .read("rule-err-missing-406", json!({ "file_path": "rule://missing" }))
        .await
        .expect_err("unknown rule")
        .to_string();
    println!("QA missing rule://missing -> {missing_err}");
    assert_eq!(
        missing_err,
        "rule:// names no active rule: missing. Available: alpha, zeta"
    );

    let subpath_err = fixture
        .read("rule-err-subpath-407", json!({ "file_path": "rule://alpha/extra" }))
        .await
        .expect_err("subpath refused")
        .to_string();
    println!("QA subpath rule://alpha/extra -> {subpath_err}");
    assert_eq!(
        subpath_err,
        "rule:// does not accept subpaths: alpha/extra; use rule://<name>"
    );

    let traversal_err = fixture
        .read("rule-err-traversal-408", json!({ "file_path": "rule://../secret" }))
        .await
        .expect_err("traversal refused")
        .to_string();
    println!("QA traversal rule://../secret -> {traversal_err}");
    assert_eq!(
        traversal_err,
        "rule:// does not accept subpaths: ../secret; use rule://<name>"
    );
    assert!(!traversal_err.contains("TOP-SECRET"));

    crate::env::set_var(horon_agent_base::prompt::NO_RULES_ENV, "1");
    let no_rules_err = fixture
        .read("rule-err-disabled-409", json!({ "file_path": "rule://alpha" }))
        .await
        .expect_err("disabled under HORON_AGENT_NO_RULES=1")
        .to_string();
    println!("QA HORON_AGENT_NO_RULES=1 rule://alpha -> {no_rules_err}");
    assert_eq!(
        no_rules_err,
        "rule:// names no active rule: alpha. No rules are active."
    );
}
