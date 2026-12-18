use super::{commit, plan};
use crate::tool::{ToolContext, ToolExecutionMode};
use horon_agent_lsp::{FileEdit, TextEdit, WorkspaceEdit};
use std::path::Path;

fn ctx(dir: &Path, call: &str) -> ToolContext {
    ToolContext {
        session_id: "lsp-edit-session".to_string(),
        message_id: "lsp-edit-message".to_string(),
        tool_call_id: call.to_string(),
        working_dir: Some(dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn edit(start_line: u32, start_character: u32, end_line: u32, end_character: u32, new_text: &str) -> TextEdit {
    TextEdit {
        start_line,
        start_character,
        end_line,
        end_character,
        new_text: new_text.to_string(),
    }
}

#[tokio::test]
async fn lsp_rename_refuses_a_file_changed_after_the_plan() {
    let dir = tempfile::tempdir().expect("temp dir");
    let changed = dir.path().join("changed.rs");
    let untouched = dir.path().join("untouched.rs");
    std::fs::write(&changed, "alpha\n").expect("seed changed");
    std::fs::write(&untouched, "beta\n").expect("seed untouched");
    let edit = WorkspaceEdit {
        files: vec![
            FileEdit {
                path: changed.clone(),
                edits: vec![edit(0, 0, 0, 5, "ALPHA")],
            },
            FileEdit {
                path: untouched.clone(),
                edits: vec![edit(0, 0, 0, 4, "BETA")],
            },
        ],
    };

    let shared = ctx(dir.path(), "lsp-stale");
    let plans = plan(&edit, dir.path()).await.expect("plan");
    std::fs::write(&changed, "alpha plus an outside edit\n").expect("external change");

    let error = commit(&shared, &plans)
        .await
        .expect_err("a changed file must refuse the call");
    assert!(format!("{error:#}").contains("changed since"), "{error:#}");
    assert_eq!(
        std::fs::read_to_string(&changed).expect("changed"),
        "alpha plus an outside edit\n",
        "the external content must survive"
    );
    assert_eq!(
        std::fs::read_to_string(&untouched).expect("untouched"),
        "beta\n",
        "nothing is written when one file is stale"
    );
}
