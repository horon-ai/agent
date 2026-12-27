use super::*;
use crate::tool::{ToolContext, ToolExecutionMode};
use serde_json::json;

pub(super) fn make_ctx(working_dir: std::path::PathBuf) -> ToolContext {
    ToolContext {
        session_id: "test-session".to_string(),
        message_id: "test-message".to_string(),
        tool_call_id: "test-call".to_string(),
        working_dir: Some(working_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// Read input with the plain listing; an omitted `hashline` follows `edit_mode`.
fn plain(path: &str) -> serde_json::Value {
    json!({"file_path": path, "hashline": false})
}

async fn read_fixture(contents: &str, extra: serde_json::Value) -> String {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("sample.txt"), contents).expect("write sample file");
    let mut input = plain("sample.txt");
    for (key, value) in extra.as_object().expect("object extras") {
        input[key] = value.clone();
    }
    ReadTool::new()
        .execute(input, make_ctx(temp.path().to_path_buf()))
        .await
        .expect("read execution should succeed")
        .output
}

#[tokio::test]
async fn read_default_output_is_byte_identical_to_legacy() {
    let expected = "    1\talpha\n    2\tbeta\n    3\tgamma\n";
    // `hashline: false` keeps the plain listing; omitted, it follows `edit_mode`.
    assert_eq!(read_fixture("alpha\nbeta\ngamma\n", json!({})).await, expected);
    assert_eq!(
        read_fixture("alpha\nbeta\ngamma\n", json!({"hashline": null})).await,
        "    1#8ed3:alpha\n    2#f44e:beta\n    3#be9d:gamma\n"
    );
}

#[tokio::test]
async fn read_distinguishes_empty_file_from_offset_past_eof() {
    assert_eq!(read_fixture("", json!({})).await, "(empty file)");
    assert_eq!(
        read_fixture("alpha\nbeta\n", json!({"offset": 100, "limit": 10})).await,
        "(no lines in requested range: starts at line 101, file has 2 lines)"
    );
}

/// Points the process at a temporary `HORON_HOME` with the given config.
pub(super) struct ConfigHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl ConfigHome {
    pub(super) fn with_config(contents: &str) -> Self {
        let home = tempfile::tempdir().expect("config home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        std::fs::write(home.path().join("config.toml"), contents).expect("write config");
        crate::config::invalidate_config_cache();
        Self { _home: home, previous }
    }
}

impl Drop for ConfigHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}
