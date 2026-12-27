#![allow(clippy::await_holding_lock)]
use super::*;

fn context(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.into(),
        message_id: "msg".into(),
        tool_call_id: "call".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

struct Home(Option<std::ffi::OsString>, #[allow(dead_code)] tempfile::TempDir);

impl Drop for Home {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn temp_home() -> Home {
    let temp = tempfile::tempdir().unwrap();
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp.path());
    Home(previous, temp)
}

#[tokio::test]
async fn a_session_id_that_could_escape_the_notes_directory_is_refused() {
    let _guard = crate::storage::lock_test_env();
    let _home = temp_home();
    let tool = ContextNotesTool::new();

    let error = tool
        .execute(json!({"text": "x"}), context("../escape"))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Invalid session id for context notes"), "{error}");
}

#[tokio::test]
async fn unknown_fields_are_rejected_instead_of_silently_reading() {
    let _guard = crate::storage::lock_test_env();
    let _home = temp_home();
    let tool = ContextNotesTool::new();

    let error = tool
        .execute(json!({"action": "add", "content": "note"}), context("ctx-unknown"))
        .await
        .expect_err("unknown fields must not silently degrade to a read")
        .to_string();
    assert!(error.contains("unknown field"), "{error}");
}
