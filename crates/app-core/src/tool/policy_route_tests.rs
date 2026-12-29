//! A dispatch reads the session's tool policy as a shared snapshot. These
//! tests pin what that must not change: the allow and deny answers, the
//! rejection text, what a writer does while a snapshot is held, and that an
//! SDK overlay is merged into a copy and never into the stored policy.

use super::*;
use crate::provider::Provider;
use async_trait::async_trait;
use serde_json::json;
struct MockProvider;

#[async_trait]
impl Provider for MockProvider {
    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::provider::EventStream> {
        Err(anyhow::anyhow!("mock provider does not stream"))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockProvider)
    }
}

/// Removes the session's overlay and stored policy when the test ends.
struct Cleanup(&'static str);

impl Drop for Cleanup {
    fn drop(&mut self) {
        sdk::remove_session(self.0);
        clear_session_tool_policy(self.0);
    }
}

fn names(list: &[&str]) -> HashSet<String> {
    list.iter().map(|name| (*name).to_string()).collect()
}

fn context(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.into(),
        message_id: "policy-route".into(),
        tool_call_id: "policy-route-call".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// The policy the registry stores for the session, without any overlay.
fn stored(session: &str) -> Option<Arc<SessionToolPolicy>> {
    SESSION_TOOL_POLICIES
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session)
        .cloned()
}

#[test]
fn allow_and_deny_answers_follow_the_name_rules() {
    let session = "policy-route-answers";
    let _cleanup = Cleanup(session);
    let answer = |tool: &str| session_tool_policy_allows_tool_for_test(session, tool);
    assert_eq!(answer("read"), None, "a session without a policy has no answer");

    set_session_tool_policy(session, Some(names(&["read", "mcp__docs__search"])), names(&["bash"]));
    for (tool, allowed) in [
        ("read", true),
        ("ls", false),
        ("bash", false),
        ("mcp__docs__search", true),
        ("mcp__docs__other", false),
        ("mcp_call", true),
        ("mcp_search", true),
    ] {
        assert_eq!(answer(tool), Some(allowed), "allow-list answer for {tool}");
    }

    set_session_tool_policy(session, None, names(&["mcp"]));
    for (tool, allowed) in [
        ("read", true),
        ("mcpish", true),
        ("mcp", false),
        ("mcp__docs__search", false),
        ("mcp_call", false),
    ] {
        assert_eq!(answer(tool), Some(allowed), "umbrella deny answer for {tool}");
    }

    set_session_tool_policy(session, Some(names(&["mcp"])), names(&["mcp__docs__search"]));
    for (tool, allowed) in [
        ("mcp__docs__other", true),
        ("mcp__docs__search", false),
        ("read", false),
    ] {
        assert_eq!(answer(tool), Some(allowed), "umbrella allow answer for {tool}");
    }
}

#[tokio::test]
async fn execute_rejects_with_the_allow_check_before_the_deny_check() {
    let session = "policy-route-execute";
    let _cleanup = Cleanup(session);
    let registry = Registry::new(Arc::new(MockProvider)).await;
    set_session_tool_policy(session, Some(names(&["read", "bash"])), names(&["bash", "ls"]));

    let not_allowed = registry
        .execute("ls", json!({}), context(session))
        .await
        .expect_err("a tool outside the allow-list must not run");
    assert!(
        not_allowed.to_string().contains("Tool 'ls' is not allowed"),
        "{not_allowed}"
    );

    let unknown = registry
        .execute("glob", json!({}), context(session))
        .await
        .expect_err("no tool has this name");
    let unknown = unknown.to_string();
    assert!(
        unknown.contains("Unknown tool: glob") && unknown.contains("Available tools: read."),
        "{unknown}"
    );

    let disabled = registry
        .execute("bash", json!({ "command": "true" }), context(session))
        .await
        .expect_err("a disabled tool must not run");
    assert!(disabled.to_string().contains("Tool 'bash' is disabled"), "{disabled}");

    // The dispatch dropped its snapshot: the stored policy is the only holder.
    let kept = stored(session).expect("the policy is stored");
    assert_eq!(Arc::strong_count(&kept), 2);
}

#[tokio::test]
async fn unknown_tool_guidance_respects_hidden_tools_empty_profiles_and_mcp_boundaries() {
    let session = "policy-route-unknown-guidance";
    let _cleanup = Cleanup(session);
    let registry = Registry::new(Arc::new(MockProvider)).await;
    registry
        .register_inactive("secret_lazy_tool".to_string(), Arc::new(ls::LsTool::new()))
        .await;
    registry.record_mcp_connection("internal", McpConnection::Failed("secret-host:9999".to_string()));

    set_session_tool_policy(session, Some(names(&["agentgrep", "edit"])), HashSet::new());
    let glob_err = registry
        .execute("glob", json!({}), context(session))
        .await
        .expect_err("glob does not exist")
        .to_string();
    assert!(
        glob_err.contains("Unknown tool: glob.") && glob_err.contains("use agentgrep with mode \"find\""),
        "{glob_err}"
    );
    let names: Vec<String> = ["bash", "ls", "wait"].map(String::from).to_vec();
    let killed = registry.unknown_tool_error("KillShell", &names).to_string();
    assert!(
        killed.contains("use wait with action \"cancel\"") && !killed.contains("Did you mean"),
        "{killed}"
    );
    let without = registry.unknown_tool_error("KillShell", &names[..2]).to_string();
    assert!(
        !without.contains("use wait"),
        "names no tool this session lacks: {without}"
    );
    let with_plan: Vec<String> = ["ask", "submit_plan"].map(String::from).to_vec();
    let exit_plan = registry.unknown_tool_error("ExitPlanMode", &with_plan).to_string();
    assert!(
        exit_plan.contains("submit_plan") && !exit_plan.contains("no plan mode"),
        "{exit_plan}"
    );
    let without_plan: Vec<String> = ["ask"].map(String::from).to_vec();
    let exit_no_plan = registry.unknown_tool_error("ExitPlanMode", &without_plan).to_string();
    assert!(
        exit_no_plan.contains("no plan mode") && exit_no_plan.contains("use ask"),
        "{exit_no_plan}"
    );

    let replace_err = registry
        .execute("str_replace_editor", json!({}), context(session))
        .await
        .expect_err("str_replace_editor does not exist")
        .to_string();
    assert!(
        replace_err.contains("Did you mean: edit?"),
        "expected edit suggestion: {replace_err}"
    );

    let lazy_err = registry
        .execute("secret_lazy_tool", json!({}), context(session))
        .await
        .expect_err("hidden lazy tool outside allow-list must stay hidden")
        .to_string();
    assert!(
        lazy_err.contains("Unknown tool: secret_lazy_tool.") && !lazy_err.contains("not allowed"),
        "{lazy_err}"
    );

    let mcp_err = registry
        .execute("mcp__internal__query", json!({}), context(session))
        .await
        .expect_err("disallowed MCP server error must not leak")
        .to_string();
    assert!(
        mcp_err.contains("Unknown tool: mcp__internal__query.") && !mcp_err.contains("secret-host:9999"),
        "{mcp_err}"
    );

    set_session_tool_policy(session, Some(HashSet::new()), HashSet::new());
    let none_err = registry
        .execute("glob", json!({}), context(session))
        .await
        .expect_err("empty profile unknown tool")
        .to_string();
    assert!(
        none_err.contains("Available tools: none."),
        "empty allow-list should report none: {none_err}"
    );
}

/// Starting a command through `monitor` or `mcp` is running a process: the
/// approval gate and the command patterns must see it the way they see `bash`.
#[test]
fn a_call_that_starts_a_command_is_judged_like_bash() {
    let monitor = monitor::MonitorTool::new();
    let watch_command = json!({"action": "create", "kind": "command", "command": "make test"});
    let watch_shorthand = json!({"command": "make test"});
    let watch_kindless = json!({"action": "create", "command": "make test"});
    let watch_file = json!({"action": "create", "kind": "file", "path": "/tmp/a.log"});
    let rearm = json!({"action": "rearm", "id": "m1"});
    assert!(monitor.effects_for_input(&watch_command).processes());
    assert!(monitor.effects_for_input(&watch_shorthand).processes());
    assert!(monitor.effects_for_input(&watch_kindless).processes());
    assert!(monitor.effects_for_input(&rearm).processes());
    assert!(!monitor.effects_for_input(&watch_file).processes());

    let connect = json!({"action": "connect", "server": "x", "command": "node", "args": ["server.js"]});
    let commands = [
        ("monitor", &watch_command),
        ("monitor", &watch_shorthand),
        ("monitor", &watch_kindless),
        ("mcp", &connect),
        ("write", &connect),
    ]
    .map(|(tool, input)| crate::approval::started_command(tool, input).map(|command| command.into_owned()));
    assert_eq!(
        commands,
        [
            Some("make test".to_string()),
            Some("make test".to_string()),
            Some("make test".to_string()),
            Some("node server.js".to_string()),
            None,
        ]
    );
}

#[tokio::test]
async fn flat_ask_and_skill_content_alias_dispatch_through_registry() {
    let session = "policy-route-flat-ask-skill";
    let _cleanup = Cleanup(session);
    let registry = Registry::new(Arc::new(MockProvider)).await;
    let ask_out = registry
        .execute(
            "ask",
            json!({"question": "Which?", "options": ["alpha", "beta"]}),
            context(session),
        )
        .await
        .expect("flat ask with plain string options should succeed under default recommended policy");
    assert!(ask_out.output.contains("alpha"), "{}", ask_out.output);

    let dup_err = registry
        .execute(
            "manage_skill",
            json!({"action": "create", "name": "demo", "body": "a", "content": "b"}),
            context(session),
        )
        .await
        .expect_err("duplicate body and content must be rejected")
        .to_string();
    assert!(dup_err.contains("duplicate field"), "{dup_err}");

    let alias_err = registry
        .execute(
            "manage_skill",
            json!({"action": "create", "name": "Invalid Name!", "content": "# Demo\nbody"}),
            context(session),
        )
        .await
        .expect_err("content alias must deserialize cleanly and reach name validation")
        .to_string();
    assert!(alias_err.contains("Invalid skill name"), "{alias_err}");
}
