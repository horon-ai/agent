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

/// A path in a result has to work in the next call, which starts from the
/// workspace whatever folder was searched.
#[tokio::test]
async fn a_search_below_the_workspace_names_files_from_the_workspace() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("a/src")).unwrap();
    fs::write(temp.path().join("a/src/lib.rs"), "fn needle_here() {}\n").unwrap();
    let query = "needle_here";
    let searches = [
        json!({"query": query, "path": "a"}),
        json!({"query": query, "path": "a", "before": 1}),
        json!({"query": query, "path": "a/src/lib.rs", "paths_only": true}),
        json!({"mode": "find", "query": "lib", "path": "a/src"}),
        json!({"mode": "outline", "path": "a", "file": "src/lib.rs"}),
        json!({"mode": "outline", "path": "a", "file": "a/src/lib.rs"}),
        json!({"mode": "outline", "path": "a/src/lib.rs"}),
        json!({"mode": "trace", "terms": ["subject:needle_here", "relation:defined"], "path": "a"}),
        json!({"mode": "locate", "query": "needle here", "path": "a"}),
    ];
    for search in searches {
        let output = AgentGrepTool::new()
            .execute(search.clone(), test_ctx(temp.path()))
            .await
            .unwrap_or_else(|error| panic!("{search}: {error}"))
            .output;
        assert!(output.contains("a/src/lib.rs"), "{search}: {output}");
        assert!(!output.contains("a/a/"), "{search}: {output}");
    }

    let ast = super::super::ast_tools::AstGrepTool::new()
        .execute(json!({"pattern": "fn $F() {}", "path": "a"}), test_ctx(temp.path()))
        .await
        .unwrap();
    assert!(ast.output.starts_with("a/src/lib.rs:1-1"), "{}", ast.output);
    for (glob, found) in [("a/**/*.rs", true), ("a/src/{lib,main}.rs", true), ("a/*.rs", false)] {
        let ast = super::super::ast_tools::AstGrepTool::new()
            .execute(json!({"pattern": "fn $F() {}", "path": glob}), test_ctx(temp.path()))
            .await
            .unwrap();
        assert_eq!(
            ast.output.starts_with("a/src/lib.rs:1-1"),
            found,
            "{glob}: {}",
            ast.output
        );
    }
}

#[tokio::test]
async fn zero_max_files_and_max_regions_clamp_to_at_least_one() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src/demo.rs"), "pub fn korean_clamp_target() {}\n").unwrap();

    for search in [
        json!({"query": "korean_clamp_target", "max_regions": 0}),
        json!({"mode": "find", "query": "demo", "max_files": 0}),
        json!({"mode": "locate", "query": "korean clamp target", "max_files": 0}),
    ] {
        let output = AgentGrepTool::new()
            .execute(search.clone(), test_ctx(temp.path()))
            .await
            .unwrap_or_else(|error| panic!("{search}: {error}"))
            .output;
        assert!(output.contains("src/demo.rs"), "{search}: {output}");
    }
}

#[tokio::test]
async fn ast_edit_handles_korean_paths_and_rejects_duplicate_paths_and_fifos() {
    let temp = tempfile::tempdir().unwrap();
    let kr_file = temp.path().join("한글모듈.rs");
    fs::write(&kr_file, "fn 인사() { let msg = old_call(\"안녕\"); }\n").unwrap();

    // Duplicate spellings of the same file must be rejected before mutating disk.
    let dup = super::super::ast_tools::AstEditTool::new()
        .execute(
            json!({
                "ops": [{"pattern": "old_call($A)", "rewrite": "new_call($A)"}],
                "paths": ["한글모듈.rs", "./한글모듈.rs"],
                "expected_replacements": 2
            }),
            test_ctx(temp.path()),
        )
        .await
        .expect_err("duplicate paths must fail");
    assert!(dup.to_string().contains("Duplicate path"), "{dup}");
    assert!(fs::read_to_string(&kr_file).unwrap().contains("old_call"));

    // Clean Korean rewrite works when path is listed once.
    let edited = super::super::ast_tools::AstEditTool::new()
        .execute(
            json!({
                "ops": [{"pattern": "old_call($A)", "rewrite": "new_call($A)"}],
                "paths": ["한글모듈.rs"],
                "expected_replacements": 1
            }),
            test_ctx(temp.path()),
        )
        .await
        .expect("korean ast_edit");
    assert!(edited.output.contains("1 replacement"), "{}", edited.output);
    assert_eq!(
        fs::read_to_string(&kr_file).unwrap(),
        "fn 인사() { let msg = new_call(\"안녕\"); }\n"
    );

    // FIFO must be rejected immediately without blocking.
    let fifo = temp.path().join("trap.rs");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success() && fifo.exists())
    {
        let err = super::super::ast_tools::AstEditTool::new()
            .execute(
                json!({
                    "ops": [{"pattern": "old_call($A)", "rewrite": "new_call($A)"}],
                    "paths": ["trap.rs"]
                }),
                test_ctx(temp.path()),
            )
            .await
            .expect_err("FIFO must be refused");
        assert!(
            err.to_string().to_ascii_lowercase().contains("not a regular file"),
            "{err}"
        );

        // ast_grep must also refuse FIFOs instead of silently reporting 0 files scanned.
        let grep_err = super::super::ast_tools::AstGrepTool::new()
            .execute(
                json!({
                    "pattern": "new_call($A)",
                    "path": "trap.rs"
                }),
                test_ctx(temp.path()),
            )
            .await
            .expect_err("ast_grep FIFO must be refused");
        assert!(
            grep_err.to_string().to_ascii_lowercase().contains("not a regular file")
                || grep_err.to_string().to_ascii_lowercase().contains("named pipe"),
            "{grep_err}"
        );
    }

    // ast_grep deduplicates aliased Korean paths and reports 0 scanned for unsupported single files.
    let dedup = super::super::ast_tools::AstGrepTool::new()
        .execute(
            json!({
                "pattern": "new_call($A)",
                "paths": ["한글모듈.rs", "./한글모듈.rs"]
            }),
            test_ctx(temp.path()),
        )
        .await
        .expect("ast_grep dedup");
    assert_eq!(dedup.output.lines().count(), 1, "{}", dedup.output);

    let txt = temp.path().join("메모.txt");
    fs::write(&txt, "new_call(\"안녕\")\n").unwrap();
    let unsupported = super::super::ast_tools::AstGrepTool::new()
        .execute(
            json!({
                "pattern": "new_call($A)",
                "path": "메모.txt"
            }),
            test_ctx(temp.path()),
        )
        .await
        .expect("ast_grep unsupported");
    assert!(unsupported.output.contains("(0 file(s)"), "{}", unsupported.output);

    assert_eq!(
        super::super::ast_tools::split_glob(r"src\**\*.rs"),
        Some((r"src\", r"**\*.rs"))
    );
    assert_eq!(
        super::super::ast_tools::split_glob(r"C:\repo\src\*.rs"),
        Some((r"C:\repo\src\", "*.rs"))
    );
}

#[test]
fn the_grep_options_of_another_agent_are_understood() {
    let settled = super::args::settle_grep_options;
    assert_eq!(
        settled(
            json!({"pattern": "a|b", "output_mode": "files_with_matches", "-n": true, "-i": true, "head_limit": 5})
        ),
        json!({"pattern": "(?i)a|b", "regex": true, "paths_only": true, "max_regions": 5})
    );
    assert_eq!(
        settled(json!({"pattern": "a.b", "regex": false, "-i": true, "-C": 2, "-A": 1})),
        json!({"pattern": "(?i)a\\.b", "regex": true, "before": 2, "after": 1})
    );
    let own = json!({"query": "a|b", "before": 1});
    assert_eq!(
        settled(own.clone()),
        own,
        "a call in this tool's own words stays literal"
    );
    assert_eq!(
        settled(json!({"pattern": "a", "-n": true, "multiline": true}))["multiline"],
        json!(true)
    );
}

#[test]
fn only_what_reads_as_a_pattern_is_searched_as_one() {
    for pattern in ["foo|bar", "fn .*main", r"\bword\b", "^use ", r"call\(", "[a-z]+_id"] {
        assert!(super::args::reads_as_regex(pattern), "{pattern}");
    }
    // Text, a pattern that matches everywhere, and one that does not compile.
    for text in ["foo.rs", "call(x)", "vec[0]", "a || b", ".*", "|", "(a|b"] {
        assert!(!super::args::reads_as_regex(text), "{text}");
    }
}

#[tokio::test]
async fn text_that_is_nowhere_and_reads_as_a_pattern_is_searched_as_one() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a.txt"), "one Foo\ntwo bar\n").unwrap();
    fs::write(temp.path().join("b.txt"), "the text x|y itself\nx\n").unwrap();
    let search = async |query: &str, paths_only: bool| {
        let ctx = test_ctx(temp.path());
        AgentGrepTool::new()
            .execute(json!({"query": query, "paths_only": paths_only}), ctx)
            .await
            .unwrap()
            .output
    };
    let output = search("Foo|bar", false).await;
    assert!(
        output.contains("matches: 2 in 1 files") && output.contains("`regex: true`"),
        "{output}"
    );
    let output = search("x|y", false).await;
    assert!(
        output.contains("matches: 1 in 1 files") && !output.contains("regex"),
        "{output}"
    );
    assert_eq!(
        search("x|y", true).await.trim(),
        "b.txt",
        "found as text, so no other search"
    );
}

#[tokio::test]
async fn a_search_that_finds_nothing_says_where_it_looked() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
    fs::write(root.join(".env.sample"), "HIDDEN=1\n").unwrap();
    fs::write(root.join("logo.png"), b"\x89PNG\0").unwrap();
    let run = async |input: serde_json::Value| AgentGrepTool::new().execute(input, test_ctx(root)).await;
    let output = async |input: serde_json::Value| run(input).await.unwrap().output;

    let nothing = output(json!({"query": "HIDDEN", "paths_only": true})).await;
    assert!(
        nothing.contains("matches: 0 in 0 files\n\nsearched: 1 files; left out: hidden"),
        "{nothing}"
    );
    let nothing = output(json!({"query": "alpha", "glob": "*.ts"})).await;
    assert!(
        nothing.contains("searched: 0 files; none fits glob `*.ts`"),
        "{nothing}"
    );
    let nothing = output(json!({"query": "fn alpha() {}\nfn beta"})).await;
    assert!(nothing.contains("a match lies within one line"), "{nothing}");
    let nothing = output(json!({"mode": "find", "query": "nowhere"})).await;
    assert!(nothing.contains("top files: 0\n\nsearched: 2 files"), "{nothing}");

    let found = output(json!({"query": "fn alpha() {}\n"})).await;
    assert!(
        found.contains("matches: 1 in 1 files") && !found.contains("searched"),
        "{found}"
    );
    let found = output(json!({"mode": "find", "glob": "*.png"})).await;
    assert!(found.contains("logo.png"), "a file without text has a name: {found}");

    for mode in ["grep", "find"] {
        let missing = run(json!({"mode": mode, "query": "alpha", "path": "nope/*.rs"})).await;
        let missing = missing.unwrap_err().to_string();
        assert!(missing.contains("Path not found: nope/*.rs; use `glob`"), "{missing}");
    }
}
