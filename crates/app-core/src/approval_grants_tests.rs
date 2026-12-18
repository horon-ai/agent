use super::*;
use std::sync::Mutex;

/// The grant file is one shared path per agent home, so tests that write it must
/// not interleave. The lock is process-wide and only exists under `cfg(test)`.
static GRANT_TEST_LOCK: Mutex<()> = Mutex::new(());

struct Sandbox {
    root: tempfile::TempDir,
    home: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Sandbox {
    fn new() -> Self {
        let lock = GRANT_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = tempfile::tempdir().expect("workspace");
        let home = tempfile::tempdir().expect("home");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::invalidate_config_cache();
        Self {
            root,
            home,
            _lock: lock,
        }
    }

    fn workspace(&self) -> std::path::PathBuf {
        self.root.path().canonicalize().expect("canonical workspace")
    }

    fn write(&self, relative: &str) -> std::path::PathBuf {
        let path = self.root.path().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(&path, b"x").expect("write");
        path
    }

    fn grant_file(&self) -> std::path::PathBuf {
        self.home.path().join("approvals.json")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        crate::env::remove_var("HORON_HOME");
        crate::config::invalidate_config_cache();
    }
}

fn request(action: &str, input: serde_json::Value, working_dir: &Path, capability: &str) -> PermissionRequest {
    PermissionRequest {
        id: "req-1".to_string(),
        action: action.to_string(),
        description: String::new(),
        rationale: String::new(),
        urgency: crate::safety::Urgency::Normal,
        wait: false,
        created_at: Timestamp::now(),
        context: Some(serde_json::json!({
            "working_dir": working_dir.display().to_string(),
            "input": input,
            "grant_capability": capability,
        })),
        run_id: None,
        expires_at: None,
        default_on_timeout: crate::safety::ApprovalDefault::Deny,
    }
}

/// The lookups the gate actually makes: answer one write with a scoped allow,
/// then ask again about the same file through `covered`, which reads the store
/// from disk. A grant only helps if the second call sees it.
#[test]
fn a_stored_grant_answers_the_next_call_through_the_production_lookup() {
    let sandbox = Sandbox::new();
    let workspace = sandbox.workspace();
    let file = sandbox.write("notes/first.md");
    let input = serde_json::json!({ "file_path": file });

    assert!(
        !covered("write", &input, Some(&workspace), ToolEffects::write()),
        "nothing has been answered yet, so the first call must ask"
    );

    let grant = grant_from_request_at(
        &request("write", input.clone(), &workspace, "write"),
        GrantScope::Path,
        Timestamp::now(),
        7,
    )
    .expect("grant");
    store(grant).expect("store");

    assert!(
        covered("write", &input, Some(&workspace), ToolEffects::write()),
        "the second write to the answered file must not ask again"
    );
    assert!(
        covered("write", &input, Some(&workspace), ToolEffects::append()),
        "a write grant also answers an append"
    );
    assert!(
        !covered("write", &input, Some(&workspace), ToolEffects::process()),
        "a process call names no capability a grant could cover"
    );
}

#[test]
fn a_path_grant_does_not_cover_a_sibling() {
    let sandbox = Sandbox::new();
    let workspace = sandbox.workspace();
    let first = sandbox.write("notes/first.md");
    let second = sandbox.write("notes/second.md");

    let grant = grant_from_request_at(
        &request("edit", serde_json::json!({ "file_path": first }), &workspace, "write"),
        GrantScope::Path,
        Timestamp::now(),
        7,
    )
    .expect("grant");

    let now = Timestamp::now();
    assert!(covered_by(
        std::slice::from_ref(&grant),
        &workspace,
        &[canonical_target(&first).expect("first")],
        GrantCapability::Write,
        now
    ));
    assert!(
        !covered_by(
            &[grant],
            &workspace,
            &[canonical_target(&second).expect("second")],
            GrantCapability::Write,
            now
        ),
        "a path grant names one file only"
    );
}

#[test]
fn an_append_grant_does_not_authorise_a_write() {
    let sandbox = Sandbox::new();
    let workspace = sandbox.workspace();
    let file = sandbox.write("log.txt");
    let input = serde_json::json!({ "file_path": file });

    let grant = grant_from_request_at(
        &request("write", input.clone(), &workspace, "append"),
        GrantScope::Path,
        Timestamp::now(),
        7,
    )
    .expect("grant");

    store(grant).expect("store the append-only grant");
    assert!(covered("write", &input, Some(&workspace), ToolEffects::append()));
    assert!(
        !covered("write", &input, Some(&workspace), ToolEffects::write()),
        "an append answer must not authorise replacing the file"
    );
}

#[test]
fn a_corrupt_grant_file_asks_again_instead_of_failing_open() {
    let sandbox = Sandbox::new();
    std::fs::write(sandbox.grant_file(), b"{ not json").expect("corrupt file");

    assert!(
        load_grants().is_empty(),
        "an unreadable grant file must yield no grants, so the next call asks"
    );
    assert!(
        sandbox.grant_file().exists(),
        "the user's file is left alone rather than deleted"
    );
}

#[test]
fn restricted_paths_match_the_raw_text_and_the_canonical_path() {
    let sandbox = Sandbox::new();
    let workspace = sandbox.workspace();
    let secret = sandbox.write("secrets/env");

    let input = serde_json::json!({ "file_path": "secrets/env" });
    assert_eq!(
        restricted_matched(&["secrets/*".to_string()], "write", &input, Some(&workspace)).as_deref(),
        Some("secrets/*"),
        "a glob matches the text the model wrote"
    );

    let canonical = secret.canonicalize().expect("canonical");
    let pattern = format!("{}/**", workspace.display());
    assert_eq!(
        restricted_matched(std::slice::from_ref(&pattern), "write", &input, Some(&workspace)).as_deref(),
        Some(pattern.as_str()),
        "a glob matches the resolved place too, so `..` cannot dodge it"
    );
    assert!(
        canonical.starts_with(&workspace),
        "the fixture must live under the workspace for the assertion above to mean anything"
    );
}

#[test]
fn tool_scope_grant_covers_tool_in_workspace_until_revoked_and_refuses_high_urgency() {
    let sandbox = Sandbox::new();
    let workspace = sandbox.workspace();
    let other_dir = tempfile::tempdir().expect("other workspace");
    let other_ws = other_dir.path().canonicalize().expect("canonical other workspace");
    let now = Timestamp::now();

    let grant = grant_from_request_at(
        &request(
            "bash",
            serde_json::json!({ "command": "echo hi" }),
            &workspace,
            "process",
        ),
        GrantScope::Tool,
        now,
        7,
    )
    .expect("normal-urgency tool request can be granted for the workspace");
    store(grant).expect("store tool grant");

    let empty = serde_json::json!({});
    let bash_effects = crate::tool::ToolEffects::process();
    let write_effects = crate::tool::ToolEffects::write();
    assert!(covered("bash", &empty, Some(&workspace), bash_effects));
    assert!(!covered("write", &empty, Some(&workspace), write_effects));
    assert!(!covered("bash", &empty, Some(&other_ws), bash_effects));

    let listed = list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].scope, "tool");
    assert_eq!(revoke(&[listed[0].id.as_str()]).unwrap(), 1);
    assert!(!covered("bash", &empty, Some(&workspace), bash_effects));

    assert!(
        grant_from_request_at(
            &request("eval", serde_json::json!({ "code": "1+1" }), &workspace, "eval"),
            GrantScope::Tool,
            now,
            7,
        )
        .is_some(),
        "a Python cell takes a tool grant exactly like a shell command"
    );

    let mut high = request(
        "bash",
        serde_json::json!({ "command": "rm -rf x" }),
        &workspace,
        "process",
    );
    high.urgency = crate::safety::Urgency::High;
    assert!(
        grant_from_request_at(&high, GrantScope::Tool, now, 7).is_none(),
        "high-urgency dual-confirm tools must never accept a tool-wide grant"
    );
}
