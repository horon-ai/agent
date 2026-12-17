/// A spawn from a named definition carries its tools, model, effort, schema,
/// and role prompt, and the caller's explicit values still win.
#[tokio::test]
async fn spawn_request_resolves_a_named_agent_definition() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());

    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).expect("definition dir");
    std::fs::write(
        definitions.join("scout.md"),
        "---\nname: scout\ndescription: Read-only investigator\ntools: [read, agentgrep, ls]\nmodel: gpt-5.5\neffort: low\noutput_schema:\n  type: object\n  properties:\n    findings:\n      type: array\n---\n\nInvestigate and report.\n",
    )
    .expect("write definition");

    let ctx = test_ctx("coord", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "scout",
        "agent": "scout",
        "prompt": "map the read path"
    }))
    .expect("spawn input should deserialize");

    let request = super::agent_spawn::spawn_request(&ctx, &params, "scout".to_string()).expect("definition resolves");
    let Request::CommSpawn {
        initial_message,
        model,
        effort,
        output_schema,
        allowed_tools,
        ..
    } = request
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(
        initial_message.as_deref(),
        Some("Investigate and report.\n\n---\n\nmap the read path")
    );
    assert_eq!(model.as_deref(), Some("gpt-5.5"));
    assert_eq!(effort.as_deref(), Some("low"));
    assert_eq!(
        allowed_tools,
        Some(vec!["read".to_string(), "agentgrep".to_string(), "ls".to_string()])
    );
    assert!(
        output_schema.is_some(),
        "a definition's output_schema must reach the child"
    );

    // An explicit spawn parameter overrides the definition.
    let explicit: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "scout",
        "agent": "scout",
        "model": "claude-opus-4-6",
        "effort": "max"
    }))
    .expect("spawn input should deserialize");
    let request = super::agent_spawn::spawn_request(&ctx, &explicit, "scout".to_string()).expect("definition resolves");
    let Request::CommSpawn { model, effort, .. } = request else {
        panic!("expected a spawn request");
    };
    assert_eq!(model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(effort.as_deref(), Some("max"));
}

/// An unknown definition name fails before any request is built.
#[tokio::test]
async fn spawn_request_rejects_an_unknown_agent_name() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");

    let ctx = test_ctx("coord", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "nobody",
        "agent": "missing"
    }))
    .expect("spawn input should deserialize");

    let error =
        super::agent_spawn::spawn_request(&ctx, &params, "nobody".to_string()).expect_err("unknown agent fails");
    assert!(error.to_string().contains("Unknown agent 'missing'"), "got: {error}");
}

/// Spawning without `agent` builds the same request as before: no allow list,
/// no definition prompt.
#[tokio::test]
async fn spawn_request_without_agent_is_unchanged() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx("coord", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "plain",
        "prompt": "do the thing"
    }))
    .expect("spawn input should deserialize");

    let request = super::agent_spawn::spawn_request(&ctx, &params, "plain".to_string()).expect("plain spawn");
    let Request::CommSpawn {
        initial_message,
        model,
        effort,
        output_schema,
        allowed_tools,
        ..
    } = request
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(initial_message.as_deref(), Some("do the thing"));
    assert_eq!(model, None);
    assert_eq!(effort, None);
    assert_eq!(output_schema, None);
    assert_eq!(allowed_tools, None);
}

/// A child with a task or role message carries the batch context apart from it;
/// a child with neither starts from the context.
#[tokio::test]
async fn spawn_many_context_stays_the_first_message_of_a_child_without_its_own() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).expect("definition dir");
    std::fs::write(
        definitions.join("scout.md"),
        "---\nname: scout\ndescription: Read-only investigator\n---\n\nInvestigate and report.\n",
    )
    .expect("write definition");
    let ctx = test_ctx("coord", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn_many",
        "context": "Use the staging database only."
    }))
    .expect("params");
    let prepared = |task: serde_json::Value| {
        let task: super::agent_spawn::SpawnBatchTask = serde_json::from_value(task).expect("task");
        let (_, request) = super::agent_spawn::prepare_task(&ctx, &params, &task).expect("prepared");
        let Request::CommSpawn {
            initial_message,
            shared_context,
            ..
        } = request
        else {
            panic!("expected a spawn request");
        };
        (initial_message, shared_context)
    };

    // A role prompt is a message of the child's own.
    assert_eq!(
        prepared(json!({"label": "scout", "agent": "scout"})),
        (
            Some("Investigate and report.".to_string()),
            Some("Use the staging database only.".to_string())
        )
    );
    // Neither a task message nor a role: the context starts the child.
    for task in [
        json!({"label": "bare"}),
        json!({"label": "blank", "initial_message": "  ", "prompt": ""}),
    ] {
        assert_eq!(
            prepared(task),
            (Some("Use the staging database only.".to_string()), None)
        );
    }
}

/// A context over the limit fails the whole batch before any child is asked for.
#[tokio::test]
async fn spawn_many_refuses_an_oversize_context_before_any_spawn() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");

    let error = CommunicateTool::new()
        .execute(
            json!({
                "action": "spawn_many",
                "context": "x".repeat(16385),
                "tasks": [{"label": "one", "prompt": "do it"}, {"label": "two"}]
            }),
            test_ctx("coord", project.path()),
        )
        .await
        .expect_err("the batch is refused, not reported per task");

    assert_eq!(
        error.to_string(),
        "the shared context is 16385 bytes, over the 16384 byte limit"
    );
}

/// Built-in definitions resolve in `spawn_many` with no `.horon/agents` files,
/// project overrides win by name, and `list_agent_defs` reports `project` vs
/// `bundled` scopes.
#[tokio::test]
async fn spawn_many_bundled_roles_resolve_and_list_agent_defs_reports_scopes() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).expect("definition dir");
    std::fs::write(
        definitions.join("reviewer.md"),
        "---\nname: reviewer\ndescription: Custom project reviewer\ntools: [read, ls]\n---\n\nProject reviewer body.\n",
    )
    .expect("write project reviewer");

    let ctx = test_ctx("coord", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn_many",
        "context": "Inspect auth middleware."
    }))
    .expect("params");

    let scout_task: super::agent_spawn::SpawnBatchTask = serde_json::from_value(json!({
        "label": "map-auth",
        "agent": "scout",
        "prompt": "trace token parsing"
    }))
    .expect("scout task");
    let (_, scout_req) = super::agent_spawn::prepare_task(&ctx, &params, &scout_task).expect("bundled scout");
    let Request::CommSpawn {
        initial_message,
        effort,
        model,
        allowed_tools,
        shared_context,
        ..
    } = scout_req
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(effort.as_deref(), Some("low"));
    assert_eq!(model, None);
    assert_eq!(shared_context.as_deref(), Some("Inspect auth middleware."));
    let scout_msg = initial_message.expect("role + task message");
    assert!(scout_msg.contains("read-only scout") && scout_msg.ends_with("\n\n---\n\ntrace token parsing"));
    let scout_tools = allowed_tools.expect("bundled scout allow list");
    assert!(scout_tools.iter().any(|tool| tool == "read"));
    assert!(
        !scout_tools
            .iter()
            .any(|tool| matches!(tool.as_str(), "write" | "edit" | "bash"))
    );

    let reviewer_task: super::agent_spawn::SpawnBatchTask = serde_json::from_value(json!({
        "label": "check-diff",
        "agent": "reviewer",
        "prompt": "audit changes"
    }))
    .expect("reviewer task");
    let (_, reviewer_req) =
        super::agent_spawn::prepare_task(&ctx, &params, &reviewer_task).expect("project reviewer wins");
    let Request::CommSpawn {
        initial_message: reviewer_msg,
        allowed_tools: reviewer_tools,
        ..
    } = reviewer_req
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(
        reviewer_msg.as_deref(),
        Some("Project reviewer body.\n\n---\n\naudit changes")
    );
    assert_eq!(reviewer_tools, Some(vec!["read".to_string(), "ls".to_string()]));

    let listed = CommunicateTool::new()
        .execute(json!({"action": "list_agent_defs"}), ctx)
        .await
        .expect("list_agent_defs succeeds");
    assert!(
        listed.output.contains("- reviewer (project): Custom project reviewer"),
        "got: {}",
        listed.output
    );
    assert!(listed.output.contains("- scout (bundled):"), "got: {}", listed.output);
    assert!(
        listed.output.contains("- security-reviewer (bundled):"),
        "got: {}",
        listed.output
    );
}

/// The discovery action lists definitions and names the directories.
#[tokio::test]
async fn list_agent_defs_action_lists_discovered_definitions() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).expect("definition dir");
    std::fs::write(
        definitions.join("scout.md"),
        "---\nname: scout\ndescription: Read-only investigator\ntools: [read, ls]\n---\n\nInvestigate.\n",
    )
    .expect("write definition");

    let ctx = test_ctx("coord", project.path());
    let output = CommunicateTool::new()
        .execute(json!({"action": "list_agent_defs"}), ctx)
        .await
        .expect("discovery action should succeed");
    assert!(output.output.contains("scout"), "got: {}", output.output);
    assert!(
        output.output.contains("Read-only investigator"),
        "got: {}",
        output.output
    );
    assert!(output.output.contains("tools: read, ls"), "got: {}", output.output);
}

/// `list_agents` still means `list`: the discovery action has its own name.
#[test]
fn list_agents_still_resolves_to_list() {
    assert_eq!(super::canonical_swarm_action("list_agents"), "list");
    assert_eq!(super::canonical_swarm_action("list_agent_defs"), "list_agent_defs");
    assert_eq!(super::canonical_swarm_action("agent_defs"), "list_agent_defs");
}
/// A consult spawn names the source session and narrows the child to the
/// read-only tool set.
#[tokio::test]
async fn spawn_request_with_source_session_uses_the_consult_tools() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx("consult", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "consult",
        "source_session": "session_source",
        "prompt": "What did we decide?"
    }))
    .expect("spawn input should deserialize");

    let request = super::agent_spawn::spawn_request(&ctx, &params, "consult".to_string()).expect("consult request");
    let Request::CommSpawn {
        source_session,
        allowed_tools,
        initial_message,
        ..
    } = request
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(source_session.as_deref(), Some("session_source"));
    assert_eq!(initial_message.as_deref(), Some("What did we decide?"));
    assert_eq!(
        allowed_tools,
        Some(vec![
            "read".to_string(),
            "agentgrep".to_string(),
            "ls".to_string(),
            "yield".to_string(),
        ])
    );
}

/// A consult wins over a definition's tools: a definition cannot hand a consult
/// child a tool that writes.
#[tokio::test]
async fn consult_source_session_replaces_a_definitions_tools() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).expect("definition dir");
    std::fs::write(
        definitions.join("scout.md"),
        "---\nname: scout\ntools: [read, write, bash]\n---\n\nInvestigate.\n",
    )
    .expect("write definition");

    let ctx = test_ctx("consult", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "consult",
        "agent": "scout",
        "source_session": "session_source"
    }))
    .expect("spawn input should deserialize");

    let request = super::agent_spawn::spawn_request(&ctx, &params, "consult".to_string()).expect("consult request");
    let Request::CommSpawn { allowed_tools, .. } = request else {
        panic!("expected a spawn request");
    };
    let allowed = allowed_tools.expect("a consult always carries an allow list");
    assert!(!allowed.iter().any(|tool| tool == "write" || tool == "bash"));
    assert!(allowed.iter().any(|tool| tool == "read"));
}

/// Without a source session the request carries neither a fork nor an allow
/// list, so an ordinary spawn stays unchanged.
#[tokio::test]
async fn spawn_request_without_source_session_is_a_plain_spawn() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx("plain", project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "plain",
        "prompt": "do the thing"
    }))
    .expect("spawn input should deserialize");

    let request = super::agent_spawn::spawn_request(&ctx, &params, "plain".to_string()).expect("plain spawn");
    let Request::CommSpawn {
        source_session,
        allowed_tools,
        ..
    } = request
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(source_session, None);
    assert_eq!(allowed_tools, None);
}

/// A named swarm spawn takes the model and effort from `[subagents.<name>]`
/// before the definition's own, an `inherit` effort stays unset for the swarm
/// default, and the call's explicit values still win.
#[tokio::test]
async fn subagent_settings_apply_to_named_swarm_spawn() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    std::fs::write(
        home.path().join("config.toml"),
        "[subagents.worker]\nmodel = \"worker-model\"\neffort = \"high\"\n\n[subagents.scout]\neffort = \"inherit\"\n",
    )
    .expect("write config");
    crate::config::Config::invalidate_cache();
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx("coord", project.path());

    let spawn = |agent: &str, extra: serde_json::Value| {
        let mut input = json!({"action": "spawn", "label": agent, "agent": agent, "prompt": "go"});
        input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let params: CommunicateInput = serde_json::from_value(input).expect("spawn input");
        let Request::CommSpawn { model, effort, .. } =
            super::agent_spawn::spawn_request(&ctx, &params, agent.to_string()).expect("spawn request")
        else {
            panic!("expected a spawn request");
        };
        (model, effort)
    };

    assert_eq!(
        spawn("worker", json!({})),
        (Some("worker-model".to_string()), Some("high".to_string()))
    );
    assert_eq!(spawn("scout", json!({})), (None, None), "inherit leaves the effort unset");
    assert_eq!(
        spawn("worker", json!({"model": "call-model", "effort": "low"})),
        (Some("call-model".to_string()), Some("low".to_string()))
    );
    crate::config::Config::invalidate_cache();
}
