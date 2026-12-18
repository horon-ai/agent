use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use super::*;
use crate::agent::Agent;
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use crate::tool::{Registry, Tool, ToolContext, ToolEffects, ToolExecutionMode, ToolOutput};

struct StubProvider;

#[async_trait]
impl Provider for StubProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        anyhow::bail!("stub provider must never be called")
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

struct ProbeTool {
    name: &'static str,
    effects: ToolEffects,
    runs: Arc<AtomicUsize>,
}

impl ProbeTool {
    fn new(name: &'static str, effects: ToolEffects) -> Self {
        Self {
            name,
            effects,
            runs: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl Tool for ProbeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Probe tool that declares the effects its test needs."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object"})
    }

    fn effects(&self) -> ToolEffects {
        self.effects
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::new("probe ran"))
    }
}

struct IsolatedHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("isolated agent home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match &self.previous {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

fn context(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "plan-mode-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

async fn registry_with_probes() -> Registry {
    let registry = Registry::empty();
    for (name, effects) in [
        ("probe_write", ToolEffects::write()),
        ("probe_read", ToolEffects::read()),
    ] {
        registry
            .register(name.to_string(), Arc::new(ProbeTool::new(name, effects)))
            .await;
    }
    registry
}

#[tokio::test]
async fn gate_applies_on_both_dispatch_paths() {
    let session = "plan-mode-both-paths";
    clear_state(session);

    let registry = registry_with_probes().await;
    // Building the agent reads config from the isolated home, so the environment
    // guard is scoped to construction and released before the calls below await.
    let agent = {
        let _env = crate::storage::lock_test_env();
        let _home = IsolatedHome::new();
        let allowed: HashSet<String> = ["probe_write", "probe_read"].iter().map(|n| n.to_string()).collect();
        Agent::new_with_session(
            Arc::new(StubProvider),
            registry.clone(),
            Session::create_with_id(session.to_string(), None, None),
            Some(allowed),
        )
    };

    set_state(session, PlanState::Planning);

    let refusal = registry
        .execute("probe_write", serde_json::json!({}), context(session))
        .await
        .expect_err("the registry path must refuse a write while planning");
    assert_eq!(refusal.to_string(), block_message("probe_write"));

    registry
        .execute("probe_read", serde_json::json!({}), context(session))
        .await
        .expect("the registry path must allow a read while planning");

    assert!(
        agent.validate_tool_allowed_for_test("probe_write").is_err(),
        "the agent path must refuse a write while planning"
    );
    agent
        .validate_tool_allowed_for_test("probe_read")
        .expect("the agent path must allow a read while planning");

    set_state(session, PlanState::Approved);

    agent
        .validate_tool_allowed_for_test("probe_write")
        .expect("an approved plan must reopen writes on the agent path");
    registry
        .execute("probe_write", serde_json::json!({}), context(session))
        .await
        .expect("an approved plan must reopen writes on the registry path");

    clear_state(session);
}
