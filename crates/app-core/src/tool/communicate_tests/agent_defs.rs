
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

/// A named swarm spawn follows the coordinator session's model preset over
/// `[subagents.<name>]`.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn model_preset_applies_to_named_swarm_spawn() {
    let _env_lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = EnvGuard::set("HORON_HOME", home.path());
    std::fs::write(
        home.path().join("config.toml"),
        "[subagents.worker]\nmodel = \"setting-model\"\neffort = \"medium\"\n\n[model_presets.focus.subagents.worker]\neffort = \"xhigh\"\n\n[model_presets.focus.subagents.all]\nmodel = \"preset-model\"\n",
    )
    .expect("write config");
    crate::config::Config::invalidate_cache();
    let provider: Arc<dyn Provider> = Arc::new(DelayedTestProvider { delay: Duration::ZERO });
    let mut agent = crate::agent::Agent::new(provider.clone(), crate::tool::Registry::new(provider).await);
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx(agent.session_id(), project.path());
    let params: CommunicateInput =
        serde_json::from_value(json!({"action": "spawn", "label": "w", "agent": "worker", "prompt": "go"}))
            .expect("spawn input");
    let spawn = || {
        let Request::CommSpawn { model, effort, .. } =
            super::agent_spawn::spawn_request(&ctx, &params, "w".to_string()).expect("spawn request")
        else {
            panic!("expected a spawn request");
        };
        (model, effort)
    };

    assert_eq!(spawn(), (Some("setting-model".into()), Some("medium".into())));
    agent.adopt_model_preset("focus").expect("adopt");
    assert_eq!(spawn(), (Some("preset-model".into()), Some("xhigh".into())));
    crate::config::Config::invalidate_cache();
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

    // A forked/child session (`parent_id.is_some()`) still resolves Claude short names
    // in subagent definitions against its provider's catalog.
    struct CatalogProvider;
    #[async_trait::async_trait]
    impl crate::provider::Provider for CatalogProvider {
        async fn complete(
            &self,
            _: &[crate::message::Message],
            _: &[crate::message::ToolDefinition],
            _: &str,
            _: Option<&str>,
        ) -> anyhow::Result<crate::provider::EventStream> {
            panic!("catalog test must not send a request")
        }
        fn name(&self) -> &str {
            "Catalog"
        }
        fn fork(&self) -> std::sync::Arc<dyn crate::provider::Provider> {
            std::sync::Arc::new(Self)
        }
        fn available_models_for_switching(&self) -> Vec<String> {
            vec![
                "anthropic/claude-sonnet-4-20250514-v1:8".to_string(),
                "anthropic/claude-sonnet-4.6".to_string(),
            ]
        }
    }
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).expect("definition dir");
    std::fs::write(
        definitions.join("claude-role.md"),
        "---\nname: claude-role\ndescription: Short model test\nmodel: sonnet\n---\n\nCheck.\n",
    )
    .expect("write claude-role");
    let child_session = crate::session::Session::create(Some("root-parent".to_string()), None);
    let child_agent = crate::agent::Agent::new_with_session(
        std::sync::Arc::new(CatalogProvider),
        crate::tool::Registry::empty(),
        child_session,
        None,
    );
    let child_ctx = test_ctx(child_agent.session_id(), project.path());
    let params: CommunicateInput = serde_json::from_value(json!({
        "action": "spawn",
        "label": "claude-role",
        "agent": "claude-role",
        "prompt": "go"
    }))
    .expect("spawn input");
    let Request::CommSpawn { model, .. } =
        super::agent_spawn::spawn_request(&child_ctx, &params, "claude-role".to_string()).expect("child spawn")
    else {
        panic!("expected a spawn request");
    };
    assert_eq!(model, Some("anthropic/claude-sonnet-4.6".to_string()));
    drop(child_agent);

    crate::config::Config::invalidate_cache();
}
