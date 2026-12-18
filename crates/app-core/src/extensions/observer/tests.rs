//! Contracts of package observation.
//!
//! Each test names one property the issue promises: a per-session sequence in
//! delivery order, one `session.start` per session even when a reconnect asks
//! again, tool metadata that cannot carry input, a bounded queue that drops and
//! counts instead of waiting, a revocation that refuses a stale observation, a
//! plan-mode rule that never starts a child just to observe, and a dispatcher
//! that publishes `tool.before`/`tool.after` only for an approved call.
//!
//! The two dispatcher cases drive `Registry::execute`, the entry point a model's
//! call takes, so the approval mode and the plan-mode refusal run where they
//! really run instead of through a helper. The package store is resolved once
//! per session and these tests point it at a throwaway home; the delivery worker
//! therefore resolves no package and starts no child.

#![allow(clippy::await_holding_lock)]

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::tool::{Registry, Tool, ToolContext, ToolExecutionMode, ToolOutput};
use async_trait::async_trait;
use serde_json::{Value, json};

/// Restores the process home when a dispatcher case ends.
struct RestoreHome(Option<OsString>);

impl RestoreHome {
    fn install(home: &Path) -> Self {
        let restore = Self(std::env::var_os("HORON_HOME"));
        crate::env::set_var("HORON_HOME", home);
        crate::config::invalidate_config_cache();
        restore
    }
}

impl Drop for RestoreHome {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> &str {
        "Echo the text it was given."
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> anyhow::Result<ToolOutput> {
        Ok(ToolOutput::new(input["text"].as_str().unwrap_or_default()))
    }
}

fn context(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_owned(),
        message_id: "observer-message".to_owned(),
        tool_call_id: format!("call-{session}"),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn sequence(state: &Arc<Mutex<SessionObserver>>) -> u64 {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).next_seq
}

/// Capture the package generation every turn entry point captures first.
///
/// The dispatcher only observes a tool call once the session has a package
/// generation, which is exactly the turn boundary this reproduces.
async fn enter_generation(session: &str) {
    let store = crate::packages::PackageStore::for_current_user().expect("a package store");
    let session_state = crate::extensions::package_snapshot::open_for(session, store);
    session_state.enter_turn(None).await.expect("a package generation");
}

#[tokio::test]
async fn an_approved_call_publishes_before_then_after() {
    let _env = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("a temporary home");
    std::fs::create_dir_all(home.path().join("packages")).expect("a package area");
    let _restore = RestoreHome::install(home.path());

    let session = "observer-approved-call";
    enter_generation(session).await;
    let state = state_for(session).expect("an observation state");
    let registry = Registry::empty();
    registry.register("echo".to_owned(), Arc::new(EchoTool)).await;

    let output = registry
        .execute("echo", json!({"text": "never-observed-input"}), context(session))
        .await
        .expect("an auto-approved call runs");
    assert_eq!(output.output, "never-observed-input");
    assert_eq!(
        sequence(&state),
        2,
        "an approved call publishes tool.before and tool.after"
    );

    forget_session(session);
    crate::extensions::package_snapshot::forget_session(session);
}
