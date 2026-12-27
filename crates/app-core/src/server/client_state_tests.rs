use anyhow::Result;
struct ReloadHistoryEnvGuard {
    prev_home: Option<std::ffi::OsString>,
    prev_runtime: Option<std::ffi::OsString>,
}

impl ReloadHistoryEnvGuard {
    fn new(home: &std::path::Path, runtime: &std::path::Path) -> Self {
        let prev_home = std::env::var_os("HORON_HOME");
        let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        crate::env::set_var("HORON_HOME", home);
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime);
        Self {
            prev_home,
            prev_runtime,
        }
    }
}

impl Drop for ReloadHistoryEnvGuard {
    fn drop(&mut self) {
        crate::server::clear_reload_marker();
        if let Some(prev_home) = self.prev_home.take() {
            crate::env::set_var("HORON_HOME", prev_home);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
        if let Some(prev_runtime) = self.prev_runtime.take() {
            crate::env::set_var("HORON_AGENT_RUNTIME_DIR", prev_runtime);
        } else {
            crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
        }
    }
}

#[test]
fn history_reload_recovery_does_not_mark_delivered_until_continuation_is_accepted() -> Result<()> {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::TempDir::new()?;
    let runtime = tempfile::TempDir::new()?;
    let _guard = ReloadHistoryEnvGuard::new(home.path(), runtime.path());
    let session_id = "session_history_store_owned";
    super::super::reload_recovery::persist_intent(
        "reload-store-owned",
        session_id,
        super::super::reload_recovery::ReloadRecoveryRole::InterruptedPeer,
        crate::protocol::ReloadRecoveryDirective {
            reconnect_notice: Some("stored notice".to_string()),
            continuation_message: "stored continuation".to_string(),
        },
        "test store intent",
    )?;

    let Some(snapshot) = super::history_reload_recovery_snapshot(session_id, None) else {
        anyhow::bail!("server-owned recovery intent should be used");
    };
    assert_eq!(snapshot.continuation_message, "stored continuation");
    assert!(
        super::super::reload_recovery::has_pending_for_session(session_id),
        "building a History payload must not consume the intent; the client may disconnect before queuing it"
    );

    let Some(snapshot_again) = super::history_reload_recovery_snapshot(session_id, None) else {
        anyhow::bail!("pending server-owned recovery intent should be re-emitted until accepted");
    };
    assert_eq!(snapshot_again.continuation_message, "stored continuation");

    assert!(
        !super::super::reload_recovery::mark_delivered_if_matching_continuation(
            session_id,
            "different continuation",
            "unit_test_mismatch",
        )?,
        "mismatched reminders must not consume a pending reload recovery intent"
    );
    assert!(super::super::reload_recovery::has_pending_for_session(session_id));

    assert!(
        super::super::reload_recovery::mark_delivered_if_matching_continuation(
            session_id,
            "stored continuation",
            "unit_test_accept",
        )?,
        "matching accepted continuation should mark the recovery intent delivered"
    );
    assert!(
        !super::super::reload_recovery::has_pending_for_session(session_id),
        "accepted continuation should consume the durable pending intent"
    );
    assert!(
        super::history_reload_recovery_snapshot(session_id, None).is_none(),
        "delivered server-owned recovery intent should no longer be emitted"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// loading_live_resume: History must read routing metadata from the state it
// already holds instead of reloading the session from disk.
// ---------------------------------------------------------------------------

struct ColdCatalogProvider;

#[async_trait::async_trait]
impl crate::provider::Provider for ColdCatalogProvider {
    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        anyhow::bail!("unused")
    }

    fn name(&self) -> &str {
        "cold"
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        vec![
            "mock-ko".to_string(),
            "mock-alt".to_string(),
            "text-embedding-3-large".to_string(),
        ]
    }

    fn fork(&self) -> std::sync::Arc<dyn crate::provider::Provider> {
        std::sync::Arc::new(ColdCatalogProvider)
    }
}

#[tokio::test]
async fn cold_history_includes_active_listable_models_without_waiting_for_memo() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("temp horon home");
    let prev_home = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp.path());
    std::fs::write(
        temp.path().join("config.toml"),
        r#"
[providers.secondary]
type = "openai-compatible"
base_url = "http://127.0.0.1:9999/v1"
default_model = "sec-fallback"
[[providers.secondary.models]]
id = "sec-chat"
[[providers.secondary.models]]
id = "sec-image"
input = ["image"]
[[providers.secondary.models]]
id = "text-embedding-3-small"

[providers.tertiary]
type = "openai-compatible"
base_url = "http://127.0.0.1:9999/v1"
default_model = "tert-default"
"#,
    )
    .expect("write config");
    crate::config::Config::invalidate_cache();

    let provider: std::sync::Arc<dyn crate::provider::Provider> = std::sync::Arc::new(ColdCatalogProvider);
    assert!(provider.ready_models_display().is_none());
    let models = super::available_models_for_history(provider);

    if let Some(prev) = prev_home {
        crate::env::set_var("HORON_HOME", prev);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
    crate::config::Config::invalidate_cache();

    assert!(models.contains(&"mock-ko".to_string()), "{models:?}");
    assert!(models.contains(&"mock-alt".to_string()), "{models:?}");
    assert!(models.contains(&"sec-chat".to_string()), "{models:?}");
    assert!(models.contains(&"tert-default".to_string()), "{models:?}");
    assert!(!models.contains(&"sec-image".to_string()), "{models:?}");
    assert!(!models.contains(&"text-embedding-3-large".to_string()), "{models:?}");
    assert!(!models.contains(&"text-embedding-3-small".to_string()), "{models:?}");
}
