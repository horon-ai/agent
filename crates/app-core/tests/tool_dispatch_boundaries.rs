//! What a dispatch does at its edges: a call that is dropped, a call that runs
//! out of time, and a result too large for the context.
//!
//! The dispatcher's fast path was reworked to do less per call. These cases pin
//! the behaviour that work had to leave alone, through the public dispatch
//! surface: a call that stops early releases everything it held and the next
//! call runs, and a large result is cut at the same size, with the same notice,
//! as before.
//!
//! Every case runs with a private `HORON_HOME`, because a result that is cut is
//! saved under it.

use horon_agent_app_core::tool::{ToolContext, ToolExecutionMode};
use std::path::Path;
/// Serializes the cases: each installs process-wide environment variables.
static TEST_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Private `HORON_HOME`, runtime directory and `HOME` for one case, restored
/// on drop.
struct IsolatedEnv {
    home: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl IsolatedEnv {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("horon-tool-boundary-home-")
            .tempdir()
            .expect("a private home");
        let runtime = tempfile::Builder::new()
            .prefix("horon-tool-boundary-runtime-")
            .tempdir()
            .expect("a private runtime directory");
        let previous = ["HORON_HOME", "HORON_AGENT_RUNTIME_DIR", "HOME"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        horon_agent_app_core::env::set_var("HORON_HOME", home.path());
        horon_agent_app_core::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        horon_agent_app_core::env::set_var("HOME", home.path());
        horon_agent_app_core::config::invalidate_config_cache();
        Self {
            home,
            _runtime: runtime,
            previous,
        }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            match value {
                Some(value) => horon_agent_app_core::env::set_var(key, value),
                None => horon_agent_app_core::env::remove_var(key),
            }
        }
        horon_agent_app_core::config::invalidate_config_cache();
    }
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

#[path = "support/package_mcp.rs"]
mod package_mcp;
