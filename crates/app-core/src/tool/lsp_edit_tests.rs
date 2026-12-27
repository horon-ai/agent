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

    let error = commit(&shared, None, &plans)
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

struct RestrictedConfigHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl RestrictedConfigHome {
    fn with_restricted(pattern: &str) -> Self {
        let home = tempfile::tempdir().expect("config home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        std::fs::write(
            home.path().join("config.toml"),
            format!("[tools]\nrestricted_paths = [\"{pattern}\"]\n"),
        )
        .expect("write config");
        crate::config::invalidate_config_cache();
        Self { _home: home, previous }
    }
}

impl Drop for RestrictedConfigHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

#[test]
fn lsp_rename_refuses_secondary_file_in_restricted_paths() {
    let _lock = crate::storage::lock_test_env();
    let _home = RestrictedConfigHome::with_restricted("secrets/**");
    let dir = tempfile::tempdir().expect("temp dir");
    let primary = dir.path().join("public.rs");
    let secret_dir = dir.path().join("secrets");
    std::fs::create_dir_all(&secret_dir).expect("create secrets dir");
    let restricted = secret_dir.join("keys.rs");
    std::fs::write(&primary, "alpha\n").expect("seed primary");
    std::fs::write(&restricted, "alpha\n").expect("seed restricted");

    let ws_edit = WorkspaceEdit {
        files: vec![
            FileEdit {
                path: primary.clone(),
                edits: vec![edit(0, 0, 0, 5, "OMEGA")],
            },
            FileEdit {
                path: restricted.clone(),
                edits: vec![edit(0, 0, 0, 5, "OMEGA")],
            },
        ],
    };
    let shared = ctx(dir.path(), "lsp-restricted");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let error = runtime.block_on(async {
        let plans = plan(&ws_edit, dir.path()).await.expect("plan");
        commit(&shared, Some(primary.as_path()), &plans)
            .await
            .expect_err("workspace edit touching a secondary restricted_paths file must be refused")
    });
    assert!(
        format!("{error:#}").contains("restricted_paths"),
        "expected restricted_paths refusal, got: {error:#}"
    );
    assert_eq!(
        std::fs::read_to_string(&primary).expect("primary"),
        "alpha\n",
        "primary file must stay untouched when secondary file is refused"
    );
    assert_eq!(
        std::fs::read_to_string(&restricted).expect("restricted"),
        "alpha\n",
        "restricted secondary file must stay untouched"
    );
}
