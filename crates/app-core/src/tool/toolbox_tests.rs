// Every async test here holds the process-wide environment lock while it
// awaits a tool call. The lock is the point: it serializes tests that mutate
// `HORON_HOME` and the hook variables. The same allowance is used by
// `concurrency_class_tests.rs` and `hook_serialization_tests.rs`.
#![cfg_attr(test, allow(clippy::await_holding_lock))]

//! Tests for the `toolbox` dispatcher.
//!
//! The dispatcher exists only to reach tools the session did not carry
//! eagerly. These tests pin the three properties that matter: a `run` is
//! indistinguishable from a direct call (same output, same hooks, same policy),
//! every `describe`/`run` result names the tool so the transcript emits a
//! reference, and a tool whose load mode is `Off` stays unreachable while no
//! promotion action exists at all.

use super::*;
use crate::config::{LoadMode, TOOLBOX_TOOL, ToolConfig, ToolLoadTiers};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

const SESSION: &str = "toolbox-tests";

struct EchoTool {
    name: &'static str,
    description: &'static str,
    concurrency: ConcurrencyClass,
    /// What this probe declares it may touch, so plan mode can be exercised
    /// against a read-only target and a write-shaped one.
    effects: ToolEffects,
}

#[async_trait::async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        self.description
    }

    fn concurrency_class(&self) -> ConcurrencyClass {
        self.concurrency
    }

    fn effects(&self) -> ToolEffects {
        self.effects
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"]
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new(format!("echo:{}", input["text"].as_str().unwrap_or_default())).with_title("Echo"))
    }
}

fn tiers(overrides: &[(&str, LoadMode)]) -> ToolLoadTiers {
    let mut load_mode = BTreeMap::new();
    for (name, mode) in overrides {
        load_mode.insert((*name).to_string(), *mode);
    }
    ToolConfig {
        profile: "full".to_string(),
        load_mode,
        ..ToolConfig::default()
    }
    .load_tiers(None, false)
}

/// Installs a session policy whose frozen tiers are exactly `tiers`, and clears
/// it when the test ends so one test cannot leak into the next.
struct PolicyGuard;

impl PolicyGuard {
    fn install(tiers: ToolLoadTiers) -> Self {
        set_session_tool_policy(SESSION, None, HashSet::new());
        register_session_load_tiers(SESSION, tiers);
        Self
    }
}

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        clear_session_tool_policy(SESSION);
    }
}

fn context() -> ToolContext {
    ToolContext {
        session_id: SESSION.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "toolbox-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// A registry holding the dispatcher plus three fake tools: a read-only one
/// that full defers, a write-shaped one that the hook test blocks, and one an
/// override turns `Off`.
async fn registry() -> Registry {
    let registry = Registry::empty();
    let mut tools = registry.tools.write().await;
    tools.insert(
        "toolbox".to_string(),
        Arc::new(toolbox::ToolboxTool::new(registry.downgrade())) as Arc<dyn Tool>,
    );
    tools.insert(
        "readonly_probe".to_string(),
        Arc::new(EchoTool {
            name: "readonly_probe",
            description: "Read-only probe that echoes its input.\nSecond line is never listed.",
            concurrency: ConcurrencyClass::Concurrent,
            effects: ToolEffects::read(),
        }) as Arc<dyn Tool>,
    );
    tools.insert(
        "write_probe".to_string(),
        Arc::new(EchoTool {
            name: "write_probe",
            description: "Write-shaped probe.",
            concurrency: ConcurrencyClass::Ordered,
            effects: ToolEffects::write(),
        }) as Arc<dyn Tool>,
    );
    tools.insert(
        "off_probe".to_string(),
        Arc::new(EchoTool {
            name: "off_probe",
            description: "Probe an override removes.",
            concurrency: ConcurrencyClass::Concurrent,
            effects: ToolEffects::read(),
        }) as Arc<dyn Tool>,
    );
    drop(tools);
    registry
}

async fn call(registry: &Registry, input: Value) -> Result<ToolOutput> {
    registry.execute(TOOLBOX_TOOL, input, context()).await
}

struct CoreStubProvider;

#[async_trait::async_trait]
impl crate::provider::Provider for CoreStubProvider {
    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::provider::EventStream> {
        anyhow::bail!("stub provider must never be called")
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn crate::provider::Provider> {
        Arc::new(CoreStubProvider)
    }
}

struct CoreHome {
    _home: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
    previous_profile: Option<std::ffi::OsString>,
}

impl CoreHome {
    fn new() -> Self {
        let previous_home = std::env::var_os("HORON_HOME");
        let previous_profile = std::env::var_os("HORON_AGENT_TOOL_PROFILE");
        let home = tempfile::tempdir().expect("temp home");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::set_var("HORON_AGENT_TOOL_PROFILE", "core");
        crate::config::invalidate_config_cache();
        Self {
            _home: home,
            previous_home,
            previous_profile,
        }
    }
}

impl Drop for CoreHome {
    fn drop(&mut self) {
        clear_session_tool_policy(SESSION);
        match self.previous_home.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        match self.previous_profile.take() {
            Some(value) => crate::env::set_var("HORON_AGENT_TOOL_PROFILE", value),
            None => crate::env::remove_var("HORON_AGENT_TOOL_PROFILE"),
        }
        crate::config::invalidate_config_cache();
    }
}

async fn core_registry() -> Registry {
    let provider: Arc<dyn crate::provider::Provider> = Arc::new(CoreStubProvider);
    let registry = Registry::new(provider).await;
    // `mcp` is the registry key the wildcard allow-list entry stands for; a
    // bare `Registry::new` has no MCP management tool until a server surface
    // registers one, so this stands in for it.
    registry
        .register(
            "mcp".to_string(),
            Arc::new(EchoTool {
                name: "mcp",
                description: "MCP server management.",
                concurrency: ConcurrencyClass::Concurrent,
                effects: ToolEffects::read(),
            }) as Arc<dyn Tool>,
        )
        .await;
    let config = &crate::config::config().tools;
    let allowed = config.selection().allowed_tools.expect("core is an allow-list");
    let tiers = config.load_tiers(Some(&allowed), true);
    set_session_tool_policy(SESSION, Some(allowed), HashSet::new());
    register_session_load_tiers(SESSION, tiers);
    registry
}

#[tokio::test]
async fn toolbox_run_reaches_undo_under_core() {
    let _guard = crate::storage::lock_test_env();
    let _home = CoreHome::new();
    let registry = core_registry().await;
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, b"original bytes\n").expect("seed file");

    let write_ctx = ToolContext {
        working_dir: Some(dir.path().to_path_buf()),
        ..context()
    };
    registry
        .execute(
            "write",
            json!({"file_path": "notes.txt", "content": "replaced bytes\n"}),
            write_ctx,
        )
        .await
        .expect("write through the direct seam");

    let output = call(&registry, json!({"action": "run", "tool": "undo", "args": {}}))
        .await
        .expect("toolbox reaches undo");
    assert_eq!(std::fs::read(&file).expect("read the file"), b"original bytes\n");
    assert_eq!(
        output.metadata.as_ref().unwrap()["tool_references"],
        json!(["undo"]),
        "a dispatched run names its target"
    );

    let error = call(&registry, json!({"action": "run", "tool": "undo", "args": {}}))
        .await
        .expect_err("nothing is left to undo");
    assert!(
        error.to_string().contains("Nothing to undo"),
        "the target's own error surfaces unchanged: {error}"
    );
}

/// Puts one session into plan mode for a test and returns it to `Off`.
struct PlanModeGuard {
    session: String,
}

impl PlanModeGuard {
    fn enter(session: &str) -> Self {
        crate::plan_mode::set_state(session, crate::plan_mode::PlanState::Planning);
        Self {
            session: session.to_string(),
        }
    }
}

impl Drop for PlanModeGuard {
    fn drop(&mut self) {
        crate::plan_mode::clear_state(&self.session);
    }
}

/// Plan mode is read-only, and the dispatcher's reach is its target's reach:
/// `list`/`describe` only read, a read-only target still runs, and a
/// write-shaped target is refused by its own effects. The refusal a model sees
/// through the dispatcher is the refusal a direct call would have produced.
#[tokio::test]
async fn toolbox_in_plan_mode_is_refused_only_through_its_target() {
    let _guard = crate::storage::lock_test_env();
    let _policy = PolicyGuard::install(tiers(&[]));
    let _plan = PlanModeGuard::enter(SESSION);
    let registry = registry().await;

    let list = call(&registry, json!({"action": "list"}))
        .await
        .expect("list only reads what the registry holds");
    assert!(list.output.contains("readonly_probe"), "{}", list.output);

    let describe = call(&registry, json!({"action": "describe", "tool": "readonly_probe"}))
        .await
        .expect("describe only reads a schema");
    assert!(describe.output.contains("readonly_probe"), "{}", describe.output);

    let read_only = call(
        &registry,
        json!({"action": "run", "tool": "readonly_probe", "args": {"text": "ok"}}),
    )
    .await
    .expect("a read-only target is allowed while planning");
    assert_eq!(read_only.output, "echo:ok");

    let direct = registry
        .execute("write_probe", json!({"text": "blocked"}), context())
        .await
        .expect_err("plan mode refuses a direct write");
    let through = call(
        &registry,
        json!({"action": "run", "tool": "write_probe", "args": {"text": "blocked"}}),
    )
    .await
    .expect_err("the same write reached through the dispatcher is refused too");
    assert_eq!(
        through.to_string(),
        direct.to_string(),
        "the dispatcher hands the model the target's own refusal"
    );
    assert!(through.to_string().contains("write_probe"), "{through}");
}

/// A tool the session cannot call is refused through the dispatcher with the
/// same wording a direct call uses, for both `describe` and `run`. The
/// dispatcher itself is still held to the allow-list: a list that omits
/// `toolbox` cannot reach anything at all.
#[tokio::test]
async fn toolbox_run_refuses_a_tool_outside_the_session_allow_list() {
    let _guard = crate::storage::lock_test_env();
    set_session_tool_policy(
        SESSION,
        Some(HashSet::from(["readonly_probe".to_string(), TOOLBOX_TOOL.to_string()])),
        HashSet::new(),
    );
    let _policy = PolicyGuard;
    let registry = registry().await;

    for input in [
        json!({"action": "run", "tool": "write_probe", "args": {"text": "no"}}),
        json!({"action": "describe", "tool": "write_probe"}),
    ] {
        let error = call(&registry, input.clone())
            .await
            .expect_err("a tool outside the allow-list is unreachable")
            .to_string();
        assert!(error.contains("not allowed"), "{error}");
        assert!(error.contains("write_probe"), "{error}");
    }

    let allowed = call(
        &registry,
        json!({"action": "run", "tool": "readonly_probe", "args": {"text": "fine"}}),
    )
    .await
    .expect("a tool the session may call still runs");
    assert_eq!(allowed.output, "echo:fine");

    set_session_tool_policy(
        SESSION,
        Some(HashSet::from(["readonly_probe".to_string()])),
        HashSet::new(),
    );
    let error = call(&registry, json!({"action": "list"}))
        .await
        .expect_err("the dispatcher is held to the allow-list too")
        .to_string();
    assert!(error.contains("not allowed"), "{error}");
    assert!(error.contains(TOOLBOX_TOOL), "{error}");
}

/// Whoever answers has only the dispatcher's line in the transcript, so the
/// request names that call and says itself what the target was asked to do.
#[tokio::test]
async fn an_approval_for_a_dispatched_call_names_its_line_and_its_arguments() {
    let _guard = crate::storage::lock_test_env();
    let _home = CoreHome::new();
    let _policy = PolicyGuard::install(tiers(&[]));
    run_approval::set_floor(SESSION, crate::config::ApprovalMode::All);
    let registry = registry().await;
    let input = json!({"text": "deploy with API_KEY=abcdef0123456789abcdef"});

    let through = call(
        &registry,
        json!({"action": "run", "tool": "write_probe", "args": input.clone()}),
    )
    .await;
    let direct = registry.execute("write_probe", input, context()).await;
    run_approval::clear_floor(SESSION);

    let asked = |result: Result<ToolOutput>| {
        let error = result.expect_err("the mode asks first");
        let queued = error
            .downcast_ref::<approval_subject::QueuedToolApproval>()
            .expect("a queued request");
        (queued.tool.clone(), queued.subject.clone())
    };
    let (tool, subject) = asked(through);
    assert_eq!(tool, "write_probe");
    assert_eq!(subject.tool_call_id.as_deref(), Some("toolbox-call"));
    let summary = subject.summary.expect("the dispatcher's line does not say it");
    assert!(summary.contains("deploy with"), "{summary}");
    assert!(!summary.contains("abcdef0123456789"), "{summary}");

    let (_, subject) = asked(direct);
    assert_eq!(subject.tool_call_id.as_deref(), Some("toolbox-call"));
    assert_eq!(subject.summary, None, "a direct call's own line says it");
}

#[tokio::test]
async fn toolbox_rejects_unknown_top_level_fields_except_unwrapped_run_args() {
    let _guard = crate::storage::lock_test_env();
    let _policy = PolicyGuard::install(tiers(&[]));
    let registry = registry().await;

    let list_err = call(&registry, json!({"action": "list", "query": "probe"}))
        .await
        .expect_err("list must reject unknown top-level keys")
        .to_string();
    assert!(
        list_err.contains("unknown field(s)") && list_err.contains("query"),
        "{list_err}"
    );

    let describe_err = call(
        &registry,
        json!({"action": "describe", "tool": "readonly_probe", "extra": 1}),
    )
    .await
    .expect_err("describe must reject unknown top-level keys")
    .to_string();
    assert!(
        describe_err.contains("unknown field(s)") && describe_err.contains("extra"),
        "{describe_err}"
    );

    let run_both_err = call(
        &registry,
        json!({"action": "run", "tool": "readonly_probe", "args": {"text": "ok"}, "bogus": true}),
    )
    .await
    .expect_err("run with explicit args must reject extra top-level keys")
    .to_string();
    assert!(
        run_both_err.contains("unknown field(s)") && run_both_err.contains("bogus"),
        "{run_both_err}"
    );

    // Unwrapped target args on `run` without `args` stay auto-rescued.
    let rescued = call(
        &registry,
        json!({"action": "run", "tool": "readonly_probe", "text": "rescued"}),
    )
    .await
    .expect("run without args still rescues top-level target arguments");
    assert_eq!(rescued.output, "echo:rescued");
}
