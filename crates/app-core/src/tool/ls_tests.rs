use super::*;
use crate::tool::ToolExecutionMode;

fn context(dir: &Path) -> ToolContext {
    ToolContext {
        session_id: "ls-tests".to_string(),
        message_id: "message".to_string(),
        tool_call_id: "call".to_string(),
        working_dir: Some(dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

async fn list(dir: &Path, input: Value) -> Result<String> {
    LsTool::new()
        .execute(input, context(dir))
        .await
        .map(|output| output.output)
}

fn tree(files: &[&str]) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("temp dir");
    for file in files {
        let path = root.path().join(file);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        std::fs::write(path, "").expect("file");
    }
    root
}

#[tokio::test]
async fn directories_come_first_and_ignored_names_stay_out() {
    let root = tree(&[
        "b.txt",
        "a.txt",
        "z/inner.rs",
        "node_modules/x.js",
        ".hidden",
        "skip.log",
        "keep.md",
        "vendor/y.c",
    ]);
    let listing = list(root.path(), json!({"ignore": ["*.log", "vendor"]}))
        .await
        .expect("list");
    assert_eq!(
        listing,
        "./\n  z/\n    inner.rs\n  a.txt\n  b.txt\n  keep.md\n\n4 files, 1 directories"
    );
}

#[tokio::test]
async fn only_a_listing_that_left_something_out_says_so() {
    let names: Vec<String> = (0..=MAX_ENTRIES).map(|index| format!("f{index:03}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let full = list(tree(&names[1..]).path(), json!({})).await.expect("list");
    assert!(
        full.ends_with("\n100 files, 0 directories") && !full.contains("truncated"),
        "{full}"
    );
    let cut = list(tree(&names).path(), json!({})).await.expect("list");
    assert!(
        cut.ends_with("\n... truncated at 100 entries\n100 files, 0 directories"),
        "{cut}"
    );
}

#[tokio::test]
async fn a_large_directory_does_not_hide_its_neighbours() {
    let mut names: Vec<String> = (0..MAX_ENTRIES).map(|index| format!("assets/f{index:03}")).collect();
    names.extend(["src/deep/main.rs", "README.md"].map(String::from));
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let listing = list(tree(&names).path(), json!({})).await.expect("list");
    assert_eq!(
        listing,
        "./\n  assets/ (100 entries)\n  src/\n    deep/\n      main.rs\n  README.md\n\n\
         ... a directory with its number of entries is not opened here; list it by its path\n\
         2 files, 3 directories"
    );
}

#[tokio::test]
async fn a_path_that_cannot_be_listed_is_named() {
    let root = tree(&["file.txt"]);
    let missing = list(root.path(), json!({"path": "gone"})).await.expect_err("missing");
    assert_eq!(missing.to_string(), "Directory not found: gone");
    let file = list(root.path(), json!({"path": "file.txt"}))
        .await
        .expect_err("a file");
    assert_eq!(file.to_string(), "Not a directory: file.txt");
}

#[test]
fn ls_omits_entries_matching_restricted_paths() {
    let _lock = crate::storage::lock_test_env();
    let cfg_home = tempfile::tempdir().expect("config home");
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", cfg_home.path());
    std::fs::write(
        cfg_home.path().join("config.toml"),
        "[tools]\nrestricted_paths = [\"**/secret/**\", \"vault.txt\"]\n",
    )
    .expect("write config");
    crate::config::invalidate_config_cache();
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::env::set_var("HORON_HOME", value),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::invalidate_config_cache();
        }
    }
    let _restore = Restore(previous);

    let root = tree(&["public.txt", "vault.txt", "secret/db_pass.txt"]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let listing = list(root.path(), json!({})).await.expect("list root");
        assert!(listing.contains("public.txt"), "{listing}");
        assert!(!listing.contains("vault.txt"), "{listing}");
        assert!(!listing.contains("db_pass.txt"), "{listing}");
        assert!(listing.contains("`restricted_paths` were left out"), "{listing}");

        let secret_listing = list(root.path(), json!({"path": "secret"})).await.expect("list secret");
        assert!(!secret_listing.contains("db_pass.txt"), "{secret_listing}");
        assert!(
            secret_listing.contains("`restricted_paths` were left out"),
            "{secret_listing}"
        );

        // "Nothing found" and "replaced" are told apart from "not looked at".
        let search = crate::tool::agentgrep::AgentGrepTool::new();
        let found = search
            .execute(
                json!({"query": "x", "path": "secret", "glob": "*.txt"}),
                context(root.path()),
            )
            .await
            .expect("search")
            .output;
        assert!(found.contains("`restricted_paths` were left out"), "{found}");
        assert!(
            !found.contains("none fits glob"),
            "withheld files matched the glob: {found}"
        );

        let located = search
            .execute(
                json!({"mode": "locate", "query": "db password", "path": "secret"}),
                context(root.path()),
            )
            .await
            .expect("locate")
            .output;
        assert!(located.contains("`restricted_paths` were left out"), "{located}");

        let traced = search
            .execute(
                json!({"mode": "trace", "terms": ["subject:db_pass", "relation:read"], "path": "secret"}),
                context(root.path()),
            )
            .await
            .expect("trace")
            .output;
        assert!(traced.contains("`restricted_paths` were left out"), "{traced}");

        std::fs::write(root.path().join("public.txt"), "hello world\n").expect("seed public");
        let replace = crate::tool::replace::ReplaceTool::new();
        let sent = json!({"pattern": "nowhere", "replacement": "y"});
        let error = replace
            .execute(sent, context(root.path()))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("`restricted_paths` were left out"), "{error}");

        let count_err = replace
            .execute(
                json!({"pattern": "hello", "replacement": "hi", "expected_count": 2}),
                context(root.path()),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(count_err.contains("`restricted_paths` were left out"), "{count_err}");

        let dry = replace
            .execute(
                json!({"pattern": "hello", "replacement": "hi", "dry_run": true}),
                context(root.path()),
            )
            .await
            .expect("dry run")
            .output;
        assert!(dry.contains("`restricted_paths` were left out"), "{dry}");
    });
}
