use super::*;
use crate::args::{FullRegionMode, SmartArgs};
use std::fs;
use tempfile::tempdir;

#[test]
fn smart_mode_returns_ranked_files_and_regions() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tui")).unwrap();
    fs::create_dir_all(dir.path().join("src/auth")).unwrap();
    fs::create_dir_all(dir.path().join("docs")).unwrap();
    fs::write(
        dir.path().join("src/tui/app.rs"),
        "fn render_status_bar() {\n    let status = auth_status();\n    println!(\"{}\", status);\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/auth/mod.rs"),
        "pub fn auth_status() -> &'static str {\n    \"ok\"\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("docs/notes.md"),
        "# Notes\nwhere is auth_status rendered\nsubject:auth_status relation:rendered\n",
    )
    .unwrap();

    let query = SmartQuery {
        subject: "auth_status".to_string(),
        relation: Relation::Rendered,
        support: vec!["ui".to_string()],
        kind: None,
        path_hint: None,
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: None,
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    assert!(!result.files.is_empty());
    assert_eq!(result.files[0].path, "src/tui/app.rs");
    assert!(!result.files[0].regions.is_empty());
    assert_eq!(result.files[0].regions[0].kind, "render-site");
    assert!(
        result
            .files
            .iter()
            .all(|file| file.path != "docs/notes.md" || file.score < result.files[0].score)
    );
}

#[test]
fn smart_kind_code_filters_out_docs() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tui")).unwrap();
    fs::create_dir_all(dir.path().join("docs")).unwrap();
    fs::write(
        dir.path().join("src/tui/app.rs"),
        "fn render_status_bar() {\n    let status = auth_status();\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("docs/notes.md"),
        "where is auth_status rendered\nsubject:auth_status relation:rendered\n",
    )
    .unwrap();

    let query = SmartQuery {
        subject: "auth_status".to_string(),
        relation: Relation::Rendered,
        support: vec![],
        kind: Some("code".to_string()),
        path_hint: None,
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: None,
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    assert!(result.files.iter().all(|f| !f.path.ends_with(".md")));
}

#[test]
fn smart_path_hint_biases_subtree() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tui")).unwrap();
    fs::create_dir_all(dir.path().join("src/other")).unwrap();
    fs::write(
        dir.path().join("src/tui/app.rs"),
        "fn render_status_bar() {\n    let status = auth_status();\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/other/app.rs"),
        "fn render_status_bar() {\n    let status = auth_status();\n}\n",
    )
    .unwrap();

    let query = SmartQuery {
        subject: "auth_status".to_string(),
        relation: Relation::Rendered,
        support: vec![],
        kind: Some("code".to_string()),
        path_hint: Some("src/tui".to_string()),
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: None,
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].path, "src/tui/app.rs");
}

#[test]
fn smart_penalizes_cli_example_files() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tui")).unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("src/tui/app.rs"),
        "fn render_status_bar() {\n    let status = auth_status();\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/main.rs"),
        "fn main() {\n    eprintln!(\"agentgrep trace subject:auth_status relation:rendered support:ui\");\n}\n",
    )
    .unwrap();

    let query = SmartQuery {
        subject: "auth_status".to_string(),
        relation: Relation::Rendered,
        support: vec!["ui".to_string()],
        kind: Some("code".to_string()),
        path_hint: None,
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: None,
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    assert_eq!(result.files[0].path, "src/tui/app.rs");
}

#[test]
fn implementation_query_prefers_owner_symbols() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tool")).unwrap();
    fs::write(
        dir.path().join("src/tool/lsp.rs"),
        "pub struct LspTool;\nimpl LspTool {}\nfn description() -> &'static str { \"LSP\" }\n",
    )
    .unwrap();

    let query = SmartQuery {
        subject: "lsp".to_string(),
        relation: Relation::Implementation,
        support: vec![],
        kind: Some("code".to_string()),
        path_hint: Some("src/tool".to_string()),
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: None,
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    assert_eq!(result.files[0].path, "src/tool/lsp.rs");
    assert!(matches!(
        result.files[0].regions[0].kind.as_str(),
        "reference" | "definition"
    ));
    assert!(result.files[0].regions[0].score >= result.files[0].regions[1].score);
}

#[test]
fn trace_context_can_compress_repeated_regions() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tool")).unwrap();
    fs::write(
        dir.path().join("src/tool/lsp.rs"),
        "pub struct LspTool;\nimpl LspTool {}\nfn execute() {\n    let lsp = true;\n    println!(\"{}\", lsp);\n}\n",
    )
    .unwrap();
    let context_path = dir.path().join("context.json");
    fs::write(
        &context_path,
        r#"{
  "known_files": [
{
  "path": "src/tool/lsp.rs",
  "structure_confidence": 0.95,
  "current_version_confidence": 0.9,
  "prune_confidence": 0.85
}
  ],
  "known_regions": [
{
  "path": "src/tool/lsp.rs",
  "start_line": 3,
  "end_line": 6,
  "body_confidence": 0.95,
  "current_version_confidence": 0.9,
  "prune_confidence": 0.9
}
  ]
}"#,
    )
    .unwrap();

    let query = SmartQuery {
        subject: "lsp".to_string(),
        relation: Relation::Implementation,
        support: vec![],
        kind: Some("code".to_string()),
        path_hint: Some("src/tool".to_string()),
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: Some(context_path.display().to_string()),
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    assert!(result.files[0].context_applied.is_some());
    assert!(
        result.files[0]
            .regions
            .iter()
            .any(|region| region.context_applied.is_some())
    );
}

#[test]
fn smart_region_bodies_cap_huge_single_lines() {
    let dir = tempdir().unwrap();
    let giant = "var x=1;".repeat(4000);
    fs::write(
        dir.path().join("minified.js"),
        format!("function handle_auth() {{{giant}}}\n"),
    )
    .unwrap();

    let query = SmartQuery {
        subject: "handle_auth".to_string(),
        relation: Relation::Defined,
        support: vec![],
        kind: None,
        path_hint: None,
    };
    let args = SmartArgs {
        terms: vec![],
        max_files: 5,
        max_regions: 5,
        full_region: FullRegionMode::Auto,
        debug_plan: false,
        debug_score: false,
        paths_only: false,
        path: None,
        file: None,
        file_type: None,
        glob: None,
        hidden: false,
        no_ignore: false,
        context_json: None,
    };

    let result = run_smart(dir.path(), &query, &args).unwrap();
    let region = &result.files[0].regions[0];
    assert!(region.body.contains("[truncated:"), "{}", region.body);
    for line in region.body.lines() {
        assert!(
            line.chars().count() < 340,
            "region body line should be bounded, got {} chars",
            line.chars().count()
        );
    }
}
