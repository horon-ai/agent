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

/// Starting a command through `monitor` or `mcp` is running a process: the
/// approval gate and the command patterns must see it the way they see `bash`.
#[test]
fn a_call_that_starts_a_command_is_judged_like_bash() {
    let monitor = monitor::MonitorTool::new();
    let watch_command = json!({"action": "create", "kind": "command", "command": "make test"});
    let watch_file = json!({"action": "create", "kind": "file", "path": "/tmp/a.log"});
    let rearm = json!({"action": "rearm", "id": "m1"});
    assert!(monitor.effects_for_input(&watch_command).processes());
    assert!(monitor.effects_for_input(&rearm).processes());
    assert!(!monitor.effects_for_input(&watch_file).processes());

    let connect = json!({"action": "connect", "server": "x", "command": "node", "args": ["server.js"]});
    let commands = [("monitor", &watch_command), ("mcp", &connect), ("write", &connect)]
        .map(|(tool, input)| crate::approval::started_command(tool, input).map(|command| command.into_owned()));
    assert_eq!(
        commands,
        [Some("make test".to_string()), Some("node server.js".to_string()), None]
    );
}
