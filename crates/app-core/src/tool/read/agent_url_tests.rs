use crate::agent_result_cache::{self};
use serde_json::json;
use std::sync::OnceLock;

const PARENT: &str = "parent-session";

/// The agent-result cache is process-global, and so is the hook configuration these
/// tests' tool calls run under: a `pre_tool`/`pre_tool_transform`/`post_tool_feedback`
/// script installed by another test sees every tool call this binary makes, which
/// broke those tests' exact call counts. Holding the shared test-env lock for the
/// whole test keeps a tool call here from landing inside another test's hook window.
async fn cache_guard() -> (tokio::sync::MutexGuard<'static, ()>, std::sync::MutexGuard<'static, ()>) {
    let env = crate::storage::lock_test_env();
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    let guard = LOCK.get_or_init(|| tokio::sync::Mutex::new(())).lock().await;
    agent_result_cache::reset_for_test();
    (guard, env)
}

#[tokio::test]
async fn agent_url_redacts_token_shaped_field_in_projected_text() {
    let _guard = cache_guard().await;
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz012345";
    agent_result_cache::publish_completed(
        "child-secret",
        PARENT,
        "done",
        Some(json!({"api_key": secret, "note": "fine"})),
    )
    .unwrap();

    let projected = agent_result_cache::read("child-secret/api_key", PARENT).unwrap();
    assert!(!projected.contains(secret), "raw token leaked: {projected}");
    assert_eq!(projected, "[REDACTED_SECRET]");

    let by_id = agent_result_cache::read("child-secret", PARENT).unwrap();
    assert!(!by_id.contains(secret));
}
