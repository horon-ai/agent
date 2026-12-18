//! The MCP source table: priority, switches, the parse cache, and trust.

use super::super::protocol::McpConfig;
use std::path::{Path, PathBuf};

/// An isolated `HORON_HOME` with an optional config.toml and a cold
/// parse cache. Other tools' files live under `<home>/external`, which is where
/// `user_home_path` resolves `~` while `HORON_HOME` is set.
struct Sandbox {
    // Dropped first, while the lock is still held, so the pin never outlives
    // the home it points into.
    _trust_file: crate::workspace_trust::TrustFileGuard,
    _guard: std::sync::MutexGuard<'static, ()>,
    home: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
    previous_disable: Option<std::ffi::OsString>,
}

impl Sandbox {
    fn with_config(config: &str) -> Self {
        let guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let previous_home = std::env::var_os("HORON_HOME");
        let previous_disable = std::env::var_os("HORON_AGENT_DISABLE_CLAUDE_MCP");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::remove_var("HORON_AGENT_DISABLE_CLAUDE_MCP");
        if !config.is_empty() {
            std::fs::write(home.path().join("config.toml"), config).expect("config");
        }
        crate::config::Config::invalidate_cache();
        let trust_file = crate::workspace_trust::set_trust_file_for_tests(home.path().join("workspace-trust.json"));
        super::clear_cache_for_tests();
        Self {
            _trust_file: trust_file,
            _guard: guard,
            home,
            previous_home,
            previous_disable,
        }
    }

    fn agent(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    fn user(&self, relative: &str) -> PathBuf {
        self.home.path().join("external").join(relative)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        match self.previous_disable.take() {
            Some(value) => crate::env::set_var("HORON_AGENT_DISABLE_CLAUDE_MCP", value),
            None => crate::env::remove_var("HORON_AGENT_DISABLE_CLAUDE_MCP"),
        }
        crate::config::Config::invalidate_cache();
    }
}

const CLAUDE_ON: &str = "[mcp]\nclaude_user = true\n";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(path, text).expect("write");
}

#[test]
fn untrusted_project_still_skipped() {
    let sandbox = Sandbox::with_config("");
    write(
        &sandbox.agent("mcp.json"),
        r#"{"mcpServers":{"horon-global":{"command":"h"}}}"#,
    );
    let project = tempfile::tempdir().expect("project");
    write(
        &project.path().join(".mcp.json"),
        r#"{"mcpServers":{"untrusted":{"command":"u"}}}"#,
    );
    // Warm the cache first: a warm user-file cache must not open the project.
    for _ in 0..2 {
        let config = McpConfig::load_for_dir(Some(project.path()));
        assert!(config.servers.contains_key("horon-global"));
        assert!(
            !config.servers.contains_key("untrusted"),
            "an untrusted project config is never loaded"
        );
    }
    crate::workspace_trust::trust_for_tests(project.path());
    assert!(
        McpConfig::load_for_dir(Some(project.path()))
            .servers
            .contains_key("untrusted")
    );
}

#[test]
fn structural_user_config_rereads() {
    let sandbox = Sandbox::with_config(CLAUDE_ON);
    write(
        &sandbox.agent("mcp.json"),
        r#"{"mcpServers":{"horon-global":{"command":"h"}}}"#,
    );
    write(
        &sandbox.user(".claude.json"),
        r#"{"mcpServers":{"claude-current":{"command":"c"}}}"#,
    );
    write(
        &sandbox.user(".claude/mcp.json"),
        r#"{"mcpServers":{"claude-legacy":{"command":"l"}}}"#,
    );
    let project = tempfile::tempdir().expect("project with no MCP config");

    // Process-wide counters: the gate runs this test alone with
    // `--test-threads=1`, so the deltas belong to it.
    let cold = horon_agent_perf_counters::snapshot();
    let warm_config = McpConfig::load_for_dir(Some(project.path()));
    let warm = horon_agent_perf_counters::snapshot();
    assert_eq!(warm_config.servers.len(), 3, "{:?}", warm_config.servers.keys());
    for _ in 0..9 {
        McpConfig::load_for_dir(Some(project.path()));
    }
    let after = horon_agent_perf_counters::snapshot();
    assert!(after.enabled, "the structural measurement needs the perf counters on");

    println!(
        "STRUCTURAL_PERF section=mcp_config source=mcp-config mcp_config_warmup_reads={} mcp_config_user_rereads={}",
        warm.mcp_config_reads - cold.mcp_config_reads,
        after.mcp_config_reads - warm.mcp_config_reads,
    );
}
