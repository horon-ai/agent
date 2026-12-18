//! Phase 7 bash-policy behaviours, proven through the public dispatch path.
//!
//! Each case drives `Registry::execute`, so the approval gate, the interceptor,
//! the shared-checkout guard and the background manager run where they actually
//! run. `HORON_HOME` and `HORON_AGENT_RUNTIME_DIR` point at per-case temp
//! directories; the cases hold one mutex because both are process-global.

use async_trait::async_trait;
use horon_agent_app_core::message::{Message, ToolDefinition};
use horon_agent_app_core::provider::{EventStream, Provider};
use horon_agent_app_core::tool::{Registry, ToolContext, ToolExecutionMode};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

static TEST_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct StubProvider;

#[async_trait]
impl Provider for StubProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Err(anyhow::anyhow!("the stub provider never completes a request"))
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

struct IsolatedEnv {
    home: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
    previous_runtime: Option<std::ffi::OsString>,
}

impl IsolatedEnv {
    fn new(label: &str, tools_table: &str) -> Self {
        let home = tempfile::Builder::new()
            .prefix(&format!("horon-bash-policy-{label}-home-"))
            .tempdir()
            .expect("a private home");
        let runtime = tempfile::Builder::new()
            .prefix(&format!("horon-bash-policy-{label}-runtime-"))
            .tempdir()
            .expect("a private runtime directory");
        let previous_home = std::env::var_os("HORON_HOME");
        let previous_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        horon_agent_app_core::env::set_var("HORON_HOME", home.path());
        horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        let config = if tools_table.is_empty() {
            String::new()
        } else {
            format!("[tools]\n{tools_table}")
        };
        std::fs::write(home.path().join("config.toml"), config).expect("the config is written");
        horon_agent_app_core::config::invalidate_config_cache();
        Self {
            home,
            _runtime: runtime,
            previous_home,
            previous_runtime,
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(value) => horon_agent_app_core::env::set_var("HORON_HOME", value),
            None => horon_agent_app_core::env::remove_var("HORON_HOME"),
        }
        match self.previous_runtime.take() {
            Some(value) => horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", value),
            None => horon_agent_app_core::env::remove_var("HORON_AGENT_RUNTIME_DIR"),
        }
        horon_agent_app_core::config::invalidate_config_cache();
    }
}

async fn registry() -> Registry {
    Registry::new(Arc::new(StubProvider)).await
}

fn context(session_id: &str, working_dir: &Path) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: format!("{session_id}-message"),
        tool_call_id: format!("{session_id}-call"),
        working_dir: Some(working_dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn a_deny_bash_pattern_blocks_the_command() {
    let _env = TEST_ENV.lock().await;
    let env = IsolatedEnv::new(
        "bash-pattern",
        "bash_patterns = [{ pattern = \"git push *\", approval = \"deny\" }]\n",
    );
    let registry = registry().await;
    let error = registry
        .execute(
            "bash",
            json!({"command": "git push origin main"}),
            context("policy-bash-pattern", env.home()),
        )
        .await
        .expect_err("a deny pattern must refuse the call");
    assert_eq!(error.to_string(), "Blocked by bash pattern 'git push *' (deny).");
}
