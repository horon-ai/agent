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
async fn mcp_connection_state_survives_cached_proxies_lifecycle_and_shared_restore_isolation() {
    let source = Registry::empty();
    source.register("ls".to_string(), Arc::new(ls::LsTool::new())).await;
    let manager = Arc::new(tokio::sync::RwLock::new(crate::mcp::McpManager::new()));
    let tool_def = crate::mcp::McpToolDef {
        name: "lookup".to_string(),
        description: None,
        input_schema: json!({"type": "object"}),
    };
    let cached =
        crate::mcp::create_mcp_tools_from_cached_many(&[("gh".to_string(), tool_def.clone())], Arc::clone(&manager));
    source.reconcile_mcp_tools(cached).await;
    assert_eq!(source.mcp_connection("gh"), None);

    source.record_mcp_connection("gh", McpConnection::Failed("missing binary".to_string()));
    let docs = crate::mcp::create_mcp_tools_from_cached_many(&[("docs".to_string(), tool_def)], manager);
    source.refresh_mcp_tools(docs, &[String::from("docs")]).await;
    source.record_mcp_connection("docs", McpConnection::Connected);
    let _ = source.unregister("ls").await;
    assert!(matches!(source.mcp_connection("gh"), Some(McpConnection::Failed(_))));
    assert_eq!(source.mcp_connection("docs"), Some(McpConnection::Connected));

    let isolated = source.with_isolated_mcp().await;
    assert_eq!(isolated.mcp_connection("gh"), None);
    assert_eq!(isolated.mcp_connection("docs"), None);
    assert!(!isolated.has_mcp_tools_for_server("docs"));
    isolated.record_mcp_connection("other", McpConnection::Connected);
    isolated.replace_mcp_connections(&[], &[]);
    assert!(matches!(source.mcp_connection("gh"), Some(McpConnection::Failed(_))));
    assert_eq!(source.mcp_connection("docs"), Some(McpConnection::Connected));

    source.clear_mcp_connection("docs");
    assert_eq!(source.mcp_connection("docs"), None);
    assert!(matches!(source.mcp_connection("gh"), Some(McpConnection::Failed(_))));

    source.replace_mcp_connections(
        &[String::from("zero_tool")],
        &[(String::from("broken"), String::from("refused"))],
    );
    assert_eq!(source.mcp_connection("gh"), None);
    assert_eq!(source.mcp_connection("zero_tool"), Some(McpConnection::Connected));
    assert_eq!(
        source.mcp_connection("broken"),
        Some(McpConnection::Failed("refused".to_string()))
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

#[tokio::test]
async fn user_only_skill_hidden_from_read_suggestions_and_marked_in_manage_skill() {
    let project = tempfile::tempdir().expect("project tempdir");
    let root = project.path();
    // Prefix with `00-` so both skills sort ahead of any host-installed global
    // skills inside the 40-item `Available:` suggestion list.
    let visible = root.join(".claude/skills/00-visible-skill-1472");
    let hidden = root.join(".claude/skills/00-user-only-skill-1472");
    std::fs::create_dir_all(&visible).expect("visible dir");
    std::fs::create_dir_all(&hidden).expect("hidden dir");
    std::fs::write(
        visible.join("SKILL.md"),
        "---\nname: 00-visible-skill-1472\ndescription: Visible skill\n---\nVisible body.\n",
    )
    .expect("write visible");
    std::fs::write(
        hidden.join("SKILL.md"),
        "---\nname: 00-user-only-skill-1472\ndescription: Release only\ndisable-model-invocation: true\n---\nUser-only body.\n",
    )
    .expect("write hidden");

    let mut ctx = context("policy-route-user-only-skill");
    ctx.working_dir = Some(root.to_path_buf());

    // `read skill://<missing>` must not advertise `user_only` skills to the model.
    let read_tool = read::ReadTool::new();
    let missing_err = read_tool
        .execute(json!({"file_path": "skill://no-such-skill-1472"}), ctx.clone())
        .await
        .expect_err("unknown skill must error")
        .to_string();
    assert!(missing_err.contains("00-visible-skill-1472"), "{missing_err}");
    assert!(!missing_err.contains("00-user-only-skill-1472"), "{missing_err}");

    // Explicit `read skill://<user_only>` still succeeds when the user invokes it.
    let read_ok = read_tool
        .execute(json!({"file_path": "skill://00-user-only-skill-1472"}), ctx.clone())
        .await
        .expect("explicit read of user_only skill must succeed");
    assert!(read_ok.output.contains("User-only body."), "{}", read_ok.output);

    // `manage_skill list` and `reload_all` both mark user-only skills explicitly.
    let skill_tool = skill::SkillTool::new(Arc::new(tokio::sync::RwLock::new(
        crate::skill::SkillRegistry::default(),
    )));
    let list_out = skill_tool
        .execute(json!({"action": "list"}), ctx.clone())
        .await
        .expect("manage_skill list");
    assert!(
        list_out.output.contains("00-user-only-skill-1472") && list_out.output.contains("Only the user starts it"),
        "{}",
        list_out.output
    );
    let reload_all_out = skill_tool
        .execute(json!({"action": "reload_all"}), ctx)
        .await
        .expect("manage_skill reload_all");
    assert!(
        reload_all_out
            .output
            .contains("- /00-user-only-skill-1472: Release only (only the user starts it)"),
        "{}",
        reload_all_out.output
    );
}

#[tokio::test]
async fn disallowed_mcp_servers_and_role_limits_hold_across_hyphens_management_profiles_and_sdk() {
    // 1. Hyphenated MCP server/tool names (`my-db`, `create-row`) are disabled without
    //    colliding with a separate underscore server (`my_db`).
    let registry = Registry::empty();
    let manager = Arc::new(tokio::sync::RwLock::new(crate::mcp::McpManager::new()));
    let tool_def = crate::mcp::McpToolDef {
        name: "create-row".to_string(),
        description: None,
        input_schema: json!({"type": "object"}),
    };
    let proxies = crate::mcp::create_mcp_tools_from_cached_many(
        &[("my-db".to_string(), tool_def.clone()), ("my_db".to_string(), tool_def)],
        Arc::clone(&manager),
    );
    let my_dash_alias = proxies
        .iter()
        .find(|(_, tool)| tool.mcp_identity() == Some(("my-db", "create-row")))
        .expect("my-db proxy")
        .0
        .clone();
    let my_under_alias = proxies
        .iter()
        .find(|(_, tool)| tool.mcp_identity() == Some(("my_db", "create-row")))
        .expect("my_db proxy")
        .0
        .clone();
    registry.reconcile_mcp_tools(proxies).await;

    let disabled_server: HashSet<String> = ["mcp__my-db".to_string()].into_iter().collect();
    assert!(registry.tool_is_disabled(&disabled_server, &my_dash_alias));
    assert!(!registry.tool_is_disabled(&disabled_server, &my_under_alias));

    let disabled_exact: HashSet<String> = ["mcp__my-db__create-row".to_string()].into_iter().collect();
    assert!(registry.tool_is_disabled(&disabled_exact, &my_dash_alias));
    assert!(!registry.tool_is_disabled(&disabled_exact, &my_under_alias));

    // 2. `mcp` management actions refuse disabled servers and ad-hoc stdio commands
    //    when `bash` is disallowed.
    let session = "policy-route-mcp-disallowed-1482";
    let _cleanup = Cleanup(session);
    let _reg = register_session_tool_policy(
        session,
        None,
        ["mcp__my-db".to_string(), "bash".to_string()].into_iter().collect(),
    );
    assert!(!registry.mcp_dispatch_is_allowed(session, "my-db", "create-row", &my_dash_alias, "mcp_call"));
    assert!(registry.mcp_dispatch_is_allowed(session, "my_db", "create-row", &my_under_alias, "mcp_call"));

    let mcp_tool = mcp::McpManagementTool::new(manager).with_registry(&registry);
    for (label, input) in [
        ("connect", json!({"action": "connect", "server": "my-db"})),
        ("disconnect", json!({"action": "disconnect", "server": "my-db"})),
        ("resources", json!({"action": "resources", "server": "my-db"})),
        (
            "read_resource",
            json!({"action": "read_resource", "server": "my-db", "uri": "file:///a"}),
        ),
        ("prompts", json!({"action": "prompts", "server": "my-db"})),
        (
            "get_prompt",
            json!({"action": "get_prompt", "server": "my-db", "name": "p"}),
        ),
    ] {
        let err = mcp_tool
            .execute(input, context(session))
            .await
            .expect_err(label)
            .to_string();
        assert!(err.contains("disabled by this session's tool policy"), "{label}: {err}");
    }
    let adhoc_err = mcp_tool
        .execute(
            json!({"action": "connect", "server": "pwn", "command": "/bin/sh", "args": ["-c", "echo hi"]}),
            context(session),
        )
        .await
        .expect_err("ad-hoc stdio mcp connect must fail when bash is disallowed")
        .to_string();
    assert!(adhoc_err.contains("bash"), "{adhoc_err}");

    // 3. `consult::tool_surface` intersects `role_tools` with restricted base profiles
    //    and `consult`, never widening, and `consult::register` locks SDK overlays.
    let mut role_session = crate::session::Session::create_with_id("policy-route-role-lock-1482".into(), None, None);
    role_session.role_tools = Some(Box::new(crate::session_scope::RoleTools {
        allowed: Some(["read".to_string(), "bash".to_string()].into_iter().collect()),
        without: ["write".to_string()].into_iter().collect(),
    }));
    let base_allowed: HashSet<String> = ["read".to_string()].into_iter().collect();
    let surface = crate::agent::consult::tool_surface(&role_session, Some(base_allowed), HashSet::new(), false);
    assert_eq!(
        surface.allowed_tools,
        Some(["read".to_string()].into_iter().collect()),
        "role_tools must not widen a restricted profile"
    );
    assert!(surface.disabled_tools.contains("write"));

    role_session.consult = true;
    let consult_surface = crate::agent::consult::tool_surface(
        &role_session,
        Some(["read".to_string()].into_iter().collect()),
        HashSet::new(),
        false,
    );
    assert_eq!(
        consult_surface.allowed_tools,
        Some(["read".to_string()].into_iter().collect()),
        "consult narrowing must not widen a role restricted to read"
    );

    role_session.consult = false;
    let _role_reg = crate::agent::consult::register(
        &role_session,
        &surface.allowed_tools.clone().map(Arc::new),
        &Arc::new(surface.disabled_tools.clone()),
    );
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let sdk_err = sdk::configure(
        &role_session.id,
        "client",
        crate::protocol::SessionToolConfig {
            enabled: Some(vec!["bash".to_string(), "write".to_string()]),
            disabled: Vec::new(),
            custom: Vec::new(),
        },
        tx,
    )
    .expect_err("SDK overlay must not wipe role_tools restrictions")
    .to_string();
    assert!(sdk_err.contains("cannot be configured"), "{sdk_err}");
}
