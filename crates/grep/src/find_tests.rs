use super::*;
use crate::args::FindArgs;
use std::fs;
use tempfile::tempdir;

#[test]
fn ranked_find_prefers_matching_paths_and_symbols() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/auth")).unwrap();
    fs::create_dir_all(dir.path().join("src/tui")).unwrap();
    fs::write(
        dir.path().join("src/auth/mod.rs"),
        "pub struct AuthStatus {}\npub fn auth_status() {}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/tui/app.rs"),
        "fn render_status_bar() {}\nfn draw_header() {}\n",
    )
    .unwrap();

    let args = FindArgs {
        query_parts: vec!["auth".to_string(), "status".to_string()],
        file_type: Some("rs".to_string()),
        paths_only: false,
        debug_score: false,
        max_files: 5,
        hidden: false,
        no_ignore: true,
        path: None,
        file: None,
        glob: None,
    };

    let result = run_find(dir.path(), &args).unwrap();
    assert!(!result.files.is_empty());
    assert_eq!(result.files[0].path, "src/auth/mod.rs");
}

#[test]
fn find_does_not_surface_irrelevant_files_from_role_boost_alone() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/app.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.path().join("README.md"), "auth status docs\n").unwrap();

    let args = FindArgs {
        query_parts: vec!["auth".to_string(), "status".to_string()],
        file_type: None,
        paths_only: false,
        debug_score: false,
        max_files: 10,
        hidden: false,
        no_ignore: true,
        path: None,
        file: None,
        glob: None,
    };

    let result = run_find(dir.path(), &args).unwrap();
    assert!(result.files.iter().all(|f| f.path != "src/app.rs"));
}

#[test]
fn find_prefers_basename_query_variant_match() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tool")).unwrap();
    fs::create_dir_all(dir.path().join("src/server")).unwrap();
    fs::write(
        dir.path().join("src/tool/debug_socket.rs"),
        "pub struct DebugSocketTool;\n",
    )
    .unwrap();
    fs::write(dir.path().join("src/server/debug.rs"), "pub fn socket_path() {}\n").unwrap();

    let args = FindArgs {
        query_parts: vec!["debug".to_string(), "socket".to_string()],
        file_type: Some("rs".to_string()),
        paths_only: false,
        debug_score: false,
        max_files: 10,
        hidden: false,
        no_ignore: true,
        path: None,
        file: None,
        glob: None,
    };

    let result = run_find(dir.path(), &args).unwrap();
    assert_eq!(result.files[0].path, "src/tool/debug_socket.rs");
}
