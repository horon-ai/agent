#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::*;

use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use async_trait::async_trait;
use serde_json::Value;
use std::ffi::OsString;

struct TestHomeGuard {
    previous: Option<OsString>,
}

impl TestHomeGuard {
    fn new(path: &std::path::Path) -> Self {
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", path);
        Self { previous }
    }
}

impl Drop for TestHomeGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            crate::env::set_var("HORON_HOME", previous);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
    }
}

struct MockProvider;

#[async_trait]
impl Provider for MockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Err(anyhow::anyhow!(
            "Mock provider should not be used for streaming completions in tool registry tests"
        ))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockProvider)
    }
}

/// The write tools create missing parent directories, which would bring a
/// project folder back that the user has renamed.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_write_does_not_bring_a_renamed_project_folder_back() {
    let _env = crate::storage::lock_test_env();
    let place = tempfile::tempdir().unwrap();
    let gone = place.path().join("old-name");
    let renamed = place.path().join("new-name");
    std::fs::create_dir_all(&renamed).unwrap();
    let registry = Registry::new(Arc::new(MockProvider)).await;
    let write = |path: String, working_dir: &std::path::Path| {
        let input = serde_json::json!({"file_path": path, "content": "hi"});
        registry.execute("write", input, mcp_test_context(working_dir))
    };
    let absolute = gone.join("src/a.txt").to_string_lossy().into_owned();
    let via_dotdot = renamed.join("../old-name/src/b.txt").to_string_lossy().into_owned();
    let via_canonical = std::fs::canonicalize(place.path())
        .unwrap()
        .join("old-name/src/c.txt")
        .to_string_lossy()
        .into_owned();
    for path in ["a.txt".to_string(), absolute, via_dotdot, via_canonical] {
        let refused = write(path, &gone).await.unwrap_err().to_string();
        assert!(refused.contains("horon session move"), "{refused}");
        assert!(!refused.contains("Create it"), "must not invite mkdir: {refused}");
    }
    assert!(!gone.exists());

    // A write outside the missing folder works, and a hashline `edit` with
    // empty `move_to: ""` on that external file is not falsely refused.
    let elsewhere = renamed.join("a.txt");
    write(elsewhere.to_string_lossy().into_owned(), &gone).await.unwrap();
    assert!(elsewhere.exists());
    let read_out = registry
        .execute(
            "read",
            serde_json::json!({"file_path": elsewhere.to_string_lossy()}),
            mcp_test_context(&gone),
        )
        .await
        .unwrap();
    let anchor = read_out
        .output
        .lines()
        .find_map(|line| {
            let token = line.split_whitespace().next()?.trim_end_matches(':');
            token.contains('#').then(|| token.to_string())
        })
        .unwrap_or_else(|| panic!("no anchor in read output: {}", read_out.output));
    registry
        .execute(
            "edit",
            serde_json::json!({
                "file_path": elsewhere.to_string_lossy(),
                "ops": [{"start_anchor": anchor, "new_text": "hello"}],
                "move_to": ""
            }),
            mcp_test_context(&gone),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "hello");

    // Empty working_dir must never act as a universal prefix.
    let empty_cwd_target = renamed.join("empty-cwd.txt");
    write(
        empty_cwd_target.to_string_lossy().into_owned(),
        std::path::Path::new(""),
    )
    .await
    .unwrap();
    assert!(empty_cwd_target.exists());

    // `redo` must not recreate a folder removed after an undo.
    let transient = place.path().join("transient");
    std::fs::create_dir_all(&transient).unwrap();
    let transient_file = transient.join("note.txt");
    let mut ctx = mcp_test_context(&transient);
    ctx.session_id = crate::session::Session::create(None, None).id;
    registry
        .execute(
            "write",
            serde_json::json!({"file_path": transient_file.to_string_lossy(), "content": "v1"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    registry
        .execute("undo", serde_json::json!({}), ctx.clone())
        .await
        .unwrap();
    std::fs::remove_dir_all(&transient).unwrap();
    let redo_err = registry
        .execute("redo", serde_json::json!({}), ctx.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(redo_err.contains("horon session move"), "{redo_err}");
    assert!(!transient.exists(), "redo must not recreate the removed folder");

    // `undo` (even with `force: true`) must not recreate a removed folder either.
    let undo_dir = place.path().join("undo-transient");
    std::fs::create_dir_all(&undo_dir).unwrap();
    let undo_file = undo_dir.join("note.txt");
    std::fs::write(&undo_file, "before").unwrap();
    let mut undo_ctx = mcp_test_context(&undo_dir);
    undo_ctx.session_id = crate::session::Session::create(None, None).id;
    registry
        .execute(
            "write",
            serde_json::json!({"file_path": undo_file.to_string_lossy(), "content": "after"}),
            undo_ctx.clone(),
        )
        .await
        .unwrap();
    std::fs::remove_dir_all(&undo_dir).unwrap();
    let undo_err = registry
        .execute("undo", serde_json::json!({"force": true}), undo_ctx.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(undo_err.contains("horon session move"), "{undo_err}");
    assert!(!undo_dir.exists(), "undo must not recreate the removed folder");
}

fn mcp_test_context(working_dir: &std::path::Path) -> ToolContext {
    ToolContext {
        session_id: "mcp-registry-lifetime".to_string(),
        message_id: "message".to_string(),
        tool_call_id: "mcp-call".to_string(),
        working_dir: Some(working_dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn test_batch_resolves_function_namespaced_tools() {
    // Tool hooks are read from the process environment, so share the
    // lock the hook tests hold while they install theirs.
    let _env_lock = crate::storage::lock_test_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let ctx = ToolContext {
        session_id: "test-batch-function-namespace".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let result = registry
        .execute(
            "batch",
            serde_json::json!({
                "tool_calls": [
                    {"tool": "functions.bash", "command": "true"},
                    {"tool": "functions.shell_exec", "command": "true"}
                ]
            }),
            ctx,
        )
        .await
        .expect("namespaced batch subcalls should execute");

    assert!(result.output.contains("Completed: 2 succeeded, 0 failed"));
    assert!(!result.output.contains("Unknown tool"));
    assert!(result.output.contains("--- [1] bash ---"));
    assert!(result.output.contains("--- [2] bash ---"));
    assert!(!result.output.contains("functions."));
}

#[tokio::test]
async fn registry_execute_enforces_session_tool_policy_after_alias_resolution() {
    // Tool hooks are read from the process environment, so share the
    // lock the hook tests hold while they install theirs.
    let _env_lock = crate::storage::lock_test_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let temp_dir = std::env::temp_dir();
    let session_id = "test-policy-deny";
    set_session_tool_policy(session_id, None, HashSet::from(["bash".to_string()]));

    let ctx = ToolContext {
        session_id: session_id.to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(temp_dir.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let result = registry
        .execute("shell_exec", serde_json::json!({"command": "true"}), ctx)
        .await;

    clear_session_tool_policy(session_id);
    assert!(result.is_err(), "deny-list should block aliased bash calls");
    assert!(result.unwrap_err().to_string().contains("Tool 'bash' is disabled"));
}

#[cfg(unix)]
#[tokio::test]
async fn registry_execute_pre_tool_hook_blocks_and_allows() {
    use std::os::unix::fs::PermissionsExt;

    let _guard = crate::storage::lock_test_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let temp = tempfile::TempDir::new().expect("temp dir");

    // Policy script: block bash calls whose input mentions "secret".
    let policy = temp.path().join("policy.sh");
    std::fs::write(
        &policy,
        "#!/bin/sh\ninput=$(cat)\ncase \"$input\" in\n  *secret*) echo \"no secrets\" >&2; exit 2 ;;\nesac\nexit 0\n",
    )
    .expect("write policy");
    std::fs::set_permissions(&policy, std::fs::Permissions::from_mode(0o755)).expect("chmod policy");

    let prev = std::env::var_os("HORON_AGENT_HOOK_PRE_TOOL");
    crate::env::set_var("HORON_AGENT_HOOK_PRE_TOOL", policy.to_string_lossy().to_string());
    // horon-agent-base is compiled without cfg(test) here, so the config cache only
    // re-checks env every 500ms; force a reload so the hook is visible now.
    crate::config::invalidate_config_cache();

    let ctx = || ToolContext {
        session_id: "test-pre-tool-hook".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let blocked = registry
        .execute(
            "bash",
            serde_json::json!({
                "command": "echo secret"
            }),
            ctx(),
        )
        .await;
    let allowed = registry
        .execute(
            "bash",
            serde_json::json!({
                "command": "true"
            }),
            ctx(),
        )
        .await;

    match prev {
        Some(value) => crate::env::set_var("HORON_AGENT_HOOK_PRE_TOOL", value),
        None => crate::env::remove_var("HORON_AGENT_HOOK_PRE_TOOL"),
    }
    crate::config::invalidate_config_cache();

    let error = blocked.expect_err("pre_tool hook should block matching input");
    assert!(
        error.to_string().contains("no secrets"),
        "hook stderr should surface in the error: {error}"
    );
    assert!(allowed.is_ok(), "non-matching input should pass the gate");
}

/// Tool that returns a fixed-size payload, for exercising the guard through the
/// real `execute()` path rather than by calling the guard directly.
struct BigOutputTool {
    chars: usize,
}

#[async_trait]
impl Tool for BigOutputTool {
    fn name(&self) -> &str {
        "big_output"
    }

    fn description(&self) -> &str {
        "Returns a large fixed payload for context guard tests."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({ "type": "object", "properties": {} })
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new("x".repeat(self.chars)))
    }
}

#[tokio::test]
async fn test_batch_guards_both_its_subcalls_and_its_own_aggregate() {
    // Tool hooks are read from the process environment, so share the
    // lock the hook tests hold while they install theirs.
    let _env_lock = crate::storage::lock_test_env();
    // Batch is how oversized results actually arrive in practice: several
    // searches fan out at once. Two separate guard applications matter here, and
    // the aggregate one is the load-bearing case: batch concatenates every
    // sub-result, so even if each sub-call were individually acceptable the
    // combined output can blow the window. That aggregate is what withheld
    // today's regression.
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    {
        let mut mgr = registry.compaction.write().await;
        *mgr = CompactionManager::new().with_budget(10_000);
    }
    registry
        .register("big_output".to_string(), Arc::new(BigOutputTool { chars: 400_000 }))
        .await;

    let ctx = |name: &str| ToolContext {
        session_id: format!("test-batch-context-guard-{name}"),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    let calls = serde_json::json!([
        { "tool": "big_output", "intent": "one" },
        { "tool": "big_output", "intent": "two" },
    ]);

    // Without an opt-in anywhere, nothing large escapes: no payload reaches the
    // transcript, only the refusal.
    let withheld = registry
        .execute(
            "batch",
            serde_json::json!({ "intent": "test", "tool_calls": calls }),
            ctx("withheld"),
        )
        .await
        .expect("batch should succeed")
        .output;
    assert!(
        withheld.contains("OUTPUT WITHHELD"),
        "batch output must be guarded, got: {}",
        &withheld[..withheld.len().min(300)]
    );
    assert!(
        !withheld.contains(&"x".repeat(100)),
        "no payload should survive when nothing opted in"
    );

    // Opting in at the batch level returns the aggregate, which is the level a
    // caller reads. The sub-calls' own refusals are inside it, since each was
    // guarded separately and neither sub-call opted in.
    let accepted = registry
        .execute(
            "batch",
            serde_json::json!({
                "intent": "test",
                "accept_large_output": true,
                "tool_calls": calls,
            }),
            ctx("accepted"),
        )
        .await
        .expect("batch should succeed")
        .output;
    // The aggregate is now returned rather than withheld: it carries the
    // per-subcall section headers, which the withheld version never reaches.
    assert!(
        !accepted.starts_with("⚠️ OUTPUT WITHHELD"),
        "batch-level opt-in should return the aggregate, got: {}",
        &accepted[..accepted.len().min(200)]
    );
    assert!(
        accepted.contains("--- [1] big_output ---"),
        "aggregate should contain per-subcall sections, got: {}",
        &accepted[..accepted.len().min(300)]
    );
    assert!(
        accepted.matches("OUTPUT WITHHELD").count() >= 1,
        "each sub-call is guarded on its own; neither opted in"
    );
}

/// Every built-in tool, normalized for every provider dialect, must be
/// sendable.
///
/// This is the guard the recurring schema-outage class never had. #446, #495,
/// #543, #655, #687, #713 and #754 were each discovered by a user whose
/// provider had gone down, then fixed by appending one keyword to one
/// provider's deny-list. Nothing checked the *other* providers for the same
/// construct, which is exactly how #754 hit Gemini through Antigravity months
/// after the same class was fixed for OpenAI.
///
/// Running the real registry through every registered dialect turns "some
/// provider is about to break" into a failing test on the commit that
/// introduces it.
#[tokio::test]
async fn tool_schemas_are_sendable_to_every_provider_dialect() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let defs = registry.definitions(None).await;
    assert!(!defs.is_empty(), "the sweep must not pass vacuously");

    let mut failures = Vec::new();
    // Not per-dialect: no provider *rejects* a property that declares no type,
    // but OpenAI refuses `strict` for the whole catalog over one (#713), so a
    // built-in tool acquiring one would silently cost every OpenAI-route agent
    // its structured-output guarantees.
    for def in &defs {
        for error in horon_agent_schema_dialect::untyped_properties(&def.input_schema) {
            failures.push(format!("tool `{}` {error}", def.name));
        }
    }
    for spec in horon_agent_schema_dialect::registry::ALL {
        for def in &defs {
            let normalized = horon_agent_schema_dialect::dialect::apply(&def.input_schema, spec);
            for error in horon_agent_schema_dialect::must_not_contain_unsupported_constructs(&normalized, spec) {
                failures.push(format!("[{}] tool `{}` {error}", spec.id, def.name));
            }
            // Over-stripping is the hazard an allow-list introduces: a dialect
            // that forgot to list `description` would produce requests that
            // succeed while silently deleting every tool's prompt text.
            for error in horon_agent_schema_dialect::must_preserve_meaning(&def.input_schema, &normalized) {
                failures.push(format!("[{}] tool `{}` lost meaning: {error}", spec.id, def.name));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "tool schemas are not sendable to every provider:\n{}",
        failures.join("\n")
    );
}

#[tokio::test]
async fn built_in_tools_reject_unknown_fields_and_empty_inputs() {
    // Tool hooks are read from the process environment, so share the
    // lock the hook tests hold while they install theirs.
    let _env_lock = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().expect("temp dir");
    let ctx = ToolContext {
        session_id: "strict-validation-session".to_string(),
        message_id: "m1".to_string(),
        tool_call_id: "c1".to_string(),
        working_dir: Some(temp.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let ask_err = ask::AskTool::new()
        .execute(
            serde_json::json!({
                "questions": [{
                    "question": "Pick",
                    "options": [{"label": "A"}, {"label": "B"}],
                    "multi_select": true
                }]
            }),
            ctx.clone(),
        )
        .await
        .expect_err("ask must reject unknown multi_select field");
    assert!(ask_err.to_string().contains("unknown field"), "{ask_err}");

    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let task_err = registry
        .execute(
            "task",
            serde_json::json!({"tasks": [{"task": "check", "priority": "high"}]}),
            ctx.clone(),
        )
        .await
        .expect_err("task must reject unknown priority field");
    assert!(task_err.to_string().contains("unknown field"), "{task_err}");

    let conv = conversation_search::ConversationSearchTool;
    for invalid in [
        serde_json::json!({"query": ""}),
        serde_json::json!({"query": "   "}),
        serde_json::json!({}),
    ] {
        let out = conv
            .execute(invalid.clone(), ctx.clone())
            .await
            .expect("empty conversation_search returns Failed verdict");
        assert_eq!(
            out.verdict,
            Some(horon_agent_tool_types::ToolVerdict::Failed),
            "expected Failed verdict for {invalid}"
        );
    }
    let conv_err = conv
        .execute(serde_json::json!({"search": "한글"}), ctx.clone())
        .await
        .expect_err("conversation_search must reject unknown search field");
    assert!(conv_err.to_string().contains("unknown field"), "{conv_err}");

    let mem = memory::MemoryTool::new_test();
    for bad in [
        serde_json::json!({"action": "list", "unknown_param": 1}),
        serde_json::json!({"action": "learn", "memory": "lesson", "skill": {"action": "create", "name": "s", "title": "bad"}}),
    ] {
        let err = mem
            .execute(bad, ctx.clone())
            .await
            .expect_err("memory must reject unknown fields");
        assert!(err.to_string().contains("unknown field"), "{err}");
    }
    let blank_err = mem
        .execute(
            serde_json::json!({"action": "remember", "content": "   ", "scope": "project"}),
            ctx.clone(),
        )
        .await
        .expect_err("memory remember must reject whitespace-only content");
    assert!(blank_err.to_string().contains("content cannot be empty"), "{blank_err}");

    let todo_err = todo::TodoTool::new()
        .execute(serde_json::json!({"items": [{"content": "x"}]}), ctx.clone())
        .await
        .expect_err("todo must reject unknown items field");
    assert!(todo_err.to_string().contains("unknown field"), "{todo_err}");

    let ls_err = ls::LsTool::new()
        .execute(serde_json::json!({"path": ".", "recursive": true}), ctx.clone())
        .await
        .expect_err("ls must reject unknown recursive field");
    assert!(ls_err.to_string().contains("unknown field"), "{ls_err}");

    let cp_err = checkpoint::CheckpointTool::new()
        .execute(serde_json::json!({"label": "x"}), ctx.clone())
        .await
        .expect_err("checkpoint must reject unknown label field");
    assert!(cp_err.to_string().contains("unknown field"), "{cp_err}");

    let rw_err = checkpoint::RewindTool::new()
        .execute(serde_json::json!({"report": "r", "target": "x"}), ctx.clone())
        .await
        .expect_err("rewind must reject unknown target field");
    assert!(rw_err.to_string().contains("unknown field"), "{rw_err}");

    let ws_empty = websearch::WebSearchTool::new()
        .execute(serde_json::json!({"query": "   "}), ctx.clone())
        .await
        .expect_err("web_search must reject blank query without hitting network");
    assert!(ws_empty.to_string().contains("query must not be empty"), "{ws_empty}");
    let ws_unknown = websearch::WebSearchTool::new()
        .execute(serde_json::json!({"query": "rust", "max_results_typo": 3}), ctx.clone())
        .await
        .expect_err("web_search must reject unknown fields");
    assert!(ws_unknown.to_string().contains("unknown field"), "{ws_unknown}");

    let write_target = temp.path().join("untouched.txt");
    let write_err = write::WriteTool::new()
        .execute(
            serde_json::json!({"file_path": write_target.to_string_lossy(), "content": "hi", "append": true}),
            ctx.clone(),
        )
        .await
        .expect_err("write must reject unknown append field");
    assert!(write_err.to_string().contains("unknown field"), "{write_err}");
    assert!(!write_target.exists(), "rejected write must not create the file");

    let bash_err = bash::BashTool::new()
        .execute(serde_json::json!({"command": "echo hi", "workdir": "."}), ctx.clone())
        .await
        .expect_err("bash must reject unknown workdir field");
    assert!(bash_err.to_string().contains("unknown field"), "{bash_err}");
    let bash_ready_err = bash::BashTool::new()
        .execute(
            serde_json::json!({"command": "echo hi", "name": "svc", "ready": {"port": 8080, "bad_key": 1}}),
            ctx.clone(),
        )
        .await
        .expect_err("bash ready must reject unknown fields");
    assert!(bash_ready_err.to_string().contains("unknown field"), "{bash_ready_err}");

    let replace_target = temp.path().join("replace.txt");
    std::fs::write(&replace_target, "before").expect("seed replace target");
    let replace_err = replace::ReplaceTool::new()
        .execute(
            serde_json::json!({
                "pattern": "before",
                "replacement": "after",
                "path": replace_target.to_string_lossy(),
                "dry_run_typo": true
            }),
            ctx.clone(),
        )
        .await
        .expect_err("replace must reject unknown dry_run_typo field");
    assert!(replace_err.to_string().contains("unknown field"), "{replace_err}");
    assert_eq!(
        std::fs::read_to_string(&replace_target).expect("read replace target"),
        "before"
    );

    let patch_err = apply_patch::ApplyPatchTool::new()
        .execute(
            serde_json::json!({"patch_text": "*** Begin Patch\n*** End Patch", "strict_typo": true}),
            ctx.clone(),
        )
        .await
        .expect_err("apply_patch must reject unknown fields");
    assert!(patch_err.to_string().contains("unknown field"), "{patch_err}");

    let irc_err = irc::IrcTool::new()
        .execute(
            serde_json::json!({"action": "list", "channel_typo": "general"}),
            ctx.clone(),
        )
        .await
        .expect_err("irc must reject unknown fields");
    assert!(irc_err.to_string().contains("unknown field"), "{irc_err}");

    let horon_unknown = horon_agent_docs::HoronAgentDocsTool::new()
        .execute(serde_json::json!({"topic": "tools"}), ctx.clone())
        .await
        .expect_err("horon docs tool must reject unknown topic field");
    assert!(horon_unknown.to_string().contains("unknown field"), "{horon_unknown}");
    let horon_blank = horon_agent_docs::HoronAgentDocsTool::new()
        .execute(serde_json::json!({"action": "search", "query": "   "}), ctx.clone())
        .await
        .expect_err("horon docs search must fail on blank query");
    assert!(
        horon_blank
            .to_string()
            .contains("Search query must contain at least one word."),
        "{horon_blank}"
    );

    let edit_target = temp.path().join("edit_target.txt");
    std::fs::write(&edit_target, "line1\n").expect("seed edit target");
    let edit_err = edit::EditTool::new()
        .execute(
            serde_json::json!({
                "file_path": edit_target.to_string_lossy(),
                "old_string": "line1",
                "new_string": "changed",
                "replace_all_typo": true
            }),
            ctx.clone(),
        )
        .await
        .expect_err("edit replace mode must reject unknown fields");
    assert!(edit_err.to_string().contains("unknown field"), "{edit_err}");
    let edit_hash_err = edit::EditTool::new()
        .execute(
            serde_json::json!({
                "file_path": edit_target.to_string_lossy(),
                "ops": [],
                "extra_typo": true
            }),
            ctx.clone(),
        )
        .await
        .expect_err("edit hashline mode must reject unknown fields");
    assert!(edit_hash_err.to_string().contains("unknown field"), "{edit_hash_err}");
    assert_eq!(
        std::fs::read_to_string(&edit_target).expect("read edit target"),
        "line1\n"
    );

    let ag_unk = agentgrep::AgentGrepTool::new()
        .execute(
            serde_json::json!({"pattern": "line1", "ignore_case": true}),
            ctx.clone(),
        )
        .await
        .expect_err("agentgrep must reject unknown fields");
    assert!(ag_unk.to_string().contains("unknown field"), "{ag_unk}");
    let ag_empty = agentgrep::AgentGrepTool::new()
        .execute(serde_json::json!({"pattern": ""}), ctx.clone())
        .await
        .expect_err("agentgrep grep must reject empty query");
    assert!(ag_empty.to_string().contains("non-empty 'query'"), "{ag_empty}");

    for (tool_name, payload) in [
        (
            "batch",
            serde_json::json!({"tool_calls": [{"tool": "ls", "parameters": {"path": "."}}], "parallel": true}),
        ),
        ("monitor", serde_json::json!({"action": "list", "interval": 5})),
        (
            "manage_skill",
            serde_json::json!({"action": "list", "extra_typo": true}),
        ),
        ("bg", serde_json::json!({"action": "list", "unknown_opt": 1})),
        (
            "ast_grep",
            serde_json::json!({"pattern": "fn $A()", "language_typo": "rust"}),
        ),
        (
            "ast_edit",
            serde_json::json!({"ops": [{"pattern": "a", "rewrite": "b"}], "paths": ["."], "dry_run_typo": true}),
        ),
        ("swarm", serde_json::json!({"action": "list", "unknown_flag": true})),
    ] {
        let err = registry
            .execute(tool_name, payload, ctx.clone())
            .await
            .expect_err(&format!("{tool_name} must reject unknown fields"));
        assert!(
            err.to_string().contains("unknown field"),
            "{tool_name} error did not mention unknown field: {err}"
        );
    }

    let mcp_manager = Arc::new(tokio::sync::RwLock::new(crate::mcp::McpManager::new()));
    let mcp_err = mcp::McpManagementTool::new(mcp_manager)
        .execute(serde_json::json!({"action": "list", "extra_opt": true}), ctx)
        .await
        .expect_err("mcp must reject unknown fields");
    assert!(mcp_err.to_string().contains("unknown field"), "{mcp_err}");
}

#[tokio::test]
async fn remaining_builtin_tools_reject_unknown_fields_while_preserving_intent() {
    let _env_lock = crate::storage::lock_test_env();
    let cfg_home = tempfile::tempdir().expect("config home");
    let previous_home = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", cfg_home.path());
    std::fs::write(cfg_home.path().join("config.toml"), "[tools]\nplan_mode = true\n").expect("write config");
    crate::config::invalidate_config_cache();
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::env::set_var("HORON_HOME", value),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::invalidate_config_cache();
        }
    }
    let _restore = Restore(previous_home);

    let dir = tempfile::tempdir().expect("tempdir");
    let sample = dir.path().join("sample.txt");
    std::fs::write(&sample, "hello world\n").expect("seed sample");

    let ctx = ToolContext {
        session_id: "strict-remaining-tools".to_string(),
        message_id: "msg-strict-2".to_string(),
        tool_call_id: "call-strict-2".to_string(),
        working_dir: Some(dir.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    // Valid read with `intent` and `accept_large_output` must still succeed.
    let ok = read::ReadTool::new()
        .execute(
            serde_json::json!({
                "file_path": "sample.txt",
                "intent": "read sample",
                "accept_large_output": true
            }),
            ctx.clone(),
        )
        .await
        .expect("read with intent and accept_large_output must succeed");
    assert!(ok.output.contains("hello world"), "{}", ok.output);

    crate::plan_mode::set_state(&ctx.session_id, crate::plan_mode::PlanState::Planning);
    let tools: Vec<(&str, Box<dyn Tool>, serde_json::Value)> = vec![
        (
            "read",
            Box::new(read::ReadTool::new()),
            serde_json::json!({"file_path": "sample.txt", "line_typo": 1}),
        ),
        (
            "goal",
            Box::new(goal::InitiativeTool::new()),
            serde_json::json!({"action": "list", "extra_flag": true}),
        ),
        (
            "browser",
            Box::new(browser::BrowserTool),
            serde_json::json!({"action": "close", "headless_typo": true}),
        ),
        (
            "generate_image",
            Box::new(generate_image::GenerateImageTool::new()),
            serde_json::json!({"prompt": "cat", "quality_typo": "hd"}),
        ),
        (
            "aux_complete",
            Box::new(aux_complete::AuxCompleteTool::new()),
            serde_json::json!({"prompt": "hi", "temperature_typo": 0.5}),
        ),
        (
            "submit_plan",
            Box::new(submit_plan::SubmitPlanTool::new()),
            serde_json::json!({"plan": "Step 1", "approve_typo": true}),
        ),
        (
            "patch",
            Box::new(patch::PatchTool::new()),
            serde_json::json!({"patch_text": "", "dry_run_typo": true}),
        ),
        (
            "schedule",
            Box::new(ambient::ScheduleTool::new()),
            serde_json::json!({"action": "list", "cron_typo": "* * * * *"}),
        ),
        (
            "memory_edit",
            Box::new(memory_edit::MemoryEditTool::new()),
            serde_json::json!({"id": "m1", "op": "forget", "force_typo": true}),
        ),
        (
            "learn",
            Box::new(memory_learn::MemoryLearnTool::new()),
            serde_json::json!({"memory": "lesson", "extra_typo": 1}),
        ),
        (
            "recall",
            Box::new(memory_recall::MemoryRecallTool::new()),
            serde_json::json!({"query": "lesson", "top_k_typo": 5}),
        ),
        (
            "reflect",
            Box::new(memory_reflect::MemoryReflectTool::new()),
            serde_json::json!({"query": "lesson", "depth_typo": 2}),
        ),
        (
            "retain",
            Box::new(memory_retain::MemoryRetainTool::new()),
            serde_json::json!({"content": "fact", "ttl_typo": 60}),
        ),
    ];

    for (name, tool, payload) in tools {
        let err = tool
            .execute(payload, ctx.clone())
            .await
            .expect_err(&format!("{name} must reject unknown fields"));
        assert!(
            err.to_string().contains("unknown field"),
            "{name} error did not mention unknown field: {err}"
        );
    }
    crate::plan_mode::set_state(&ctx.session_id, crate::plan_mode::PlanState::Off);
}

#[tokio::test]
async fn failing_skill_memory_and_invalid_outputs_carry_failed_verdict() {
    let _env_lock = crate::storage::lock_test_env();
    let cfg_home = tempfile::tempdir().expect("config home");
    let previous_home = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", cfg_home.path());
    std::fs::write(cfg_home.path().join("config.toml"), "[tools]\nmanaged_skills = false\n").expect("write config");
    crate::config::invalidate_config_cache();
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::env::set_var("HORON_HOME", value),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::invalidate_config_cache();
        }
    }
    let _restore = Restore(previous_home);

    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = ToolContext {
        session_id: "verdict-audit".to_string(),
        message_id: "msg-verdict".to_string(),
        tool_call_id: "call-verdict".to_string(),
        working_dir: Some(dir.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let skill_registry = Arc::new(tokio::sync::RwLock::new(
        crate::skill::SkillRegistry::load_global().expect("skills"),
    ));
    let skill_tool = skill::SkillTool::new(skill_registry);
    for payload in [
        serde_json::json!({"action": "read", "name": "no-such-skill"}),
        serde_json::json!({"action": "reload", "name": "no-such-skill"}),
        serde_json::json!({"action": "create", "name": "demo", "description": "d", "body": "b"}),
        serde_json::json!({"action": "update", "name": "demo", "description": "d", "body": "b"}),
        serde_json::json!({"action": "install", "name": "demo"}),
    ] {
        let out = skill_tool
            .execute(payload.clone(), ctx.clone())
            .await
            .expect("skill output");
        assert_eq!(
            out.verdict,
            Some(horon_agent_tool_types::ToolVerdict::Failed),
            "manage_skill {payload} must report ToolVerdict::Failed, got {out:?}"
        );
    }

    let mem_tool = memory::MemoryTool::new();
    for payload in [
        serde_json::json!({"action": "forget", "id": "missing_mem_id"}),
        serde_json::json!({"action": "update", "id": "missing_mem_id", "content": "updated"}),
    ] {
        let out = mem_tool
            .execute(payload.clone(), ctx.clone())
            .await
            .expect("memory output");
        assert_eq!(
            out.verdict,
            Some(horon_agent_tool_types::ToolVerdict::Failed),
            "memory {payload} must report ToolVerdict::Failed, got {out:?}"
        );
    }

    let inv_out = invalid::InvalidTool::new()
        .execute(serde_json::json!({"tool": "read", "error": "missing file_path"}), ctx)
        .await
        .expect("invalid output");
    assert_eq!(
        inv_out.verdict,
        Some(horon_agent_tool_types::ToolVerdict::Failed),
        "invalid tool must report ToolVerdict::Failed"
    );
}

#[path = "tests/mcp_collision.rs"]
mod mcp_collision;

#[path = "hook_serialization_tests.rs"]
mod hook_serialization_tests;

#[path = "tests/sdk.rs"]
mod sdk_tests;
