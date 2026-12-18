use super::*;
use crate::protocol::{ServerEvent, SessionToolConfig, SessionToolDefinition};
use serde_json::json;
use tokio::sync::mpsc;

fn custom(name: &str) -> SessionToolDefinition {
    SessionToolDefinition {
        name: name.into(),
        description: "SDK callback".into(),
        parameters: json!({"type":"object"}),
    }
}
fn ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.into(),
        message_id: "sdk-test".into(),
        tool_call_id: "sdk-parent".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}
struct Cleanup(String);
impl Drop for Cleanup {
    fn drop(&mut self) {
        sdk::remove_session(&self.0);
        clear_session_tool_policy(&self.0);
    }
}

#[tokio::test]
async fn sdk_callbacks_owner_scoped_override_errors_and_disconnect() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _home = TestHomeGuard::new(home.path());
    let session = "sdk-callback";
    let _cleanup = Cleanup(session.into());
    let (tx, mut rx) = mpsc::unbounded_channel();
    sdk::configure(
        session,
        "callback-owner",
        SessionToolConfig {
            enabled: Some(vec![]),
            custom: vec![custom("read")],
            ..Default::default()
        },
        tx,
    )
    .unwrap();
    let registry = Registry::new(Arc::new(MockProvider)).await;
    for error in [None, Some("callback failed".to_string())] {
        let run_registry = registry.clone();
        let task = tokio::spawn(async move {
            run_registry
                .execute("read", json!({"file_path":"never read this"}), ctx(session))
                .await
        });
        let ServerEvent::ToolCall {
            call_id,
            name,
            input,
            session_id,
        } = rx.recv().await.unwrap()
        else {
            panic!("expected callback")
        };
        assert_eq!(session_id, session);
        assert_eq!(name, "read");
        assert_eq!(input["file_path"], "never read this");
        assert!(sdk::complete("other", session, &call_id, "forged".into(), None).is_err());
        assert!(sdk::complete("callback-owner", "other-session", &call_id, "forged".into(), None).is_err());
        sdk::complete(
            "callback-owner",
            session,
            &call_id,
            "callback output".into(),
            error.clone(),
        )
        .unwrap();
        let result = task.await.unwrap();
        if error.is_some() {
            assert!(result.unwrap_err().to_string().contains("callback failed"));
        } else {
            assert_eq!(result.unwrap().output, "callback output");
        }
        assert!(sdk::complete("callback-owner", session, &call_id, "duplicate".into(), None).is_err());
    }
    let run_registry = registry.clone();
    let task = tokio::spawn(async move { run_registry.execute("read", json!({}), ctx(session)).await });
    rx.recv().await.unwrap();
    drop(sdk::ConnectionGuard("callback-owner".into()));
    assert!(task.await.unwrap().unwrap_err().to_string().contains("disconnected"));
    assert!(
        registry
            .execute("read", json!({}), ctx(session))
            .await
            .unwrap_err()
            .to_string()
            .contains("disconnected")
    );
}
