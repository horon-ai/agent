use super::UndoTool;
use crate::tool::write::WriteTool;
use crate::tool::{Tool, ToolContext, ToolExecutionMode};
use std::path::Path;

fn context(dir: &Path, session: &str, call: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: call.to_string(),
        working_dir: Some(dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn write_input(path: &str, content: &str) -> serde_json::Value {
    serde_json::json!({"file_path": path, "content": content})
}

#[tokio::test]
async fn undo_refuses_after_external_change_and_force_overrides() {
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("drifted.txt");
    std::fs::write(&file, b"before\n").expect("seed file");

    let ctx = context(dir.path(), "undo-refuses", "write-1");
    WriteTool::new()
        .execute(write_input("drifted.txt", "written by tool\n"), ctx.clone())
        .await
        .expect("write");

    std::fs::write(&file, b"edited outside the tool\n").expect("external edit");

    let error = UndoTool::new()
        .execute(serde_json::json!({"force": false}), ctx.clone())
        .await
        .expect_err("undo must refuse a stale file");
    let message = format!("{error:#}");
    assert!(
        message.contains(&file.display().to_string()),
        "refusal must name the path, got: {message}"
    );
    assert!(
        message.contains("expected sha256"),
        "refusal must state the reason, got: {message}"
    );
    assert!(
        message.contains("force: true"),
        "refusal must say how to override, got: {message}"
    );
    assert_eq!(
        std::fs::read(&file).expect("read after refusal"),
        b"edited outside the tool\n",
        "a refused undo must not clobber the externally edited file"
    );

    UndoTool::new()
        .execute(serde_json::json!({"force": true}), ctx)
        .await
        .expect("forced undo");

    assert_eq!(
        std::fs::read(&file).expect("read after forced undo"),
        b"before\n",
        "force must restore the recorded before-state"
    );
}

/// Two files changed by one call, and the second one made unwritable.
#[tokio::test]
async fn an_undo_that_cannot_finish_changes_nothing_and_can_run_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (first, second) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    let ctx = context(dir.path(), "undo-half", "two-files");
    let change = |path: &Path| super::PendingFile {
        path: path.to_path_buf(),
        before: super::bytes(b"before"),
        after: super::bytes(b"after"),
    };
    for path in [&first, &second] {
        std::fs::write(path, "after").expect("seed");
    }
    super::record(&ctx, vec![change(&first), change(&second)]);
    let set_readonly = |readonly: bool| {
        let mut permissions = std::fs::metadata(&second).expect("metadata").permissions();
        permissions.set_readonly(readonly);
        std::fs::set_permissions(&second, permissions).expect("permissions");
    };
    let read = |path: &Path| std::fs::read_to_string(path).expect("read");

    set_readonly(true);
    let tool = UndoTool::new();
    let undo = || tool.execute(serde_json::json!({}), ctx.clone());
    let error = undo().await.expect_err("a read-only file cannot be restored");
    assert!(format!("{error:#}").contains("b.txt"), "{error:#}");
    assert_eq!((read(&first), read(&second)), ("after".into(), "after".into()));

    set_readonly(false);
    undo().await.expect("the same undo succeeds later");
    assert_eq!((read(&first), read(&second)), ("before".into(), "before".into()));
}
