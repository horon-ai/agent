use super::*;
use std::fs;

fn test_ctx(root: &Path) -> ToolContext {
    ToolContext {
        session_id: "test".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(root.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn execute_runs_linked_grep() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(temp.path().join("src")).expect("mkdir");
    fs::write(
        temp.path().join("src/app.rs"),
        "pub fn auth_status() {}\nfn render_status_bar() {}\n",
    )
    .expect("write file");

    let tool = AgentGrepTool::new();
    let ctx = test_ctx(temp.path());
    let output = tool
        .execute(
            json!({"mode": "grep", "query": "auth_status", "path": ".", "type": "rs"}),
            ctx,
        )
        .await
        .expect("tool output");
    assert!(output.output.contains("query: auth_status"));
    assert!(output.output.contains("src/app.rs"));
    assert!(output.output.contains("@ 1 pub fn auth_status() {}"));
}

#[tokio::test]
async fn grep_context_merges_overlaps_and_preserves_paths_only() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("sample.txt"),
        "skip\nbefore\nneedle\nbridge\nneedle\nafter\nskip\n",
    )
    .unwrap();
    let tool = AgentGrepTool::new();
    let run = |input| tool.execute(input, test_ctx(temp.path()));
    let contextual = run(json!({"query": "needle", "before": 1, "after": 1})).await.unwrap();
    assert!(
        contextual
            .output
            .contains("    2 before\n  @ 3 needle\n    4 bridge\n  @ 5 needle\n    6 after")
    );
    assert_eq!(contextual.output.matches("4 bridge").count(), 1);
    assert!(!contextual.output.contains("skip"));
    let zero = run(json!({"query": "needle", "before": 0, "after": 0})).await.unwrap();
    let omitted = run(json!({"query": "needle"})).await.unwrap();
    assert_eq!(zero.output, omitted.output);
    let paths = run(json!({"query": "needle", "before": 1, "after": 1, "paths_only": true}))
        .await
        .unwrap();
    assert_eq!(paths.output, "sample.txt");
}
