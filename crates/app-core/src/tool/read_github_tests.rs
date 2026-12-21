//! `pr://` and `issue://`: the addresses, the page made from an answer, and a
//! read through a stand-in for `gh`.

use super::*;
use crate::tool::{Tool, ToolExecutionMode};
use serde_json::json;

fn address(uri: &str) -> (Option<&str>, Wanted<'_>) {
    let address = Address::parse(uri).expect(uri);
    (address.repository, address.wanted)
}

#[test]
fn addresses_name_a_list_one_entry_or_its_changes() {
    assert_eq!(address("pr://"), (None, Wanted::List));
    assert_eq!(address("PR://12"), (None, Wanted::One(12)));
    assert_eq!(
        address("issue://horon-ai/agent"),
        (Some("horon-ai/agent"), Wanted::List)
    );
    assert_eq!(
        address("issue://horon-ai/agent/7/"),
        (Some("horon-ai/agent"), Wanted::One(7))
    );
    assert_eq!(address("pr://12/diff"), (None, Wanted::Diff(12, None)));
    assert_eq!(
        address("pr://a/b.c/12/diff/src/main.rs"),
        (Some("a/b.c"), Wanted::Diff(12, Some("src/main.rs")))
    );
    for wrong in [
        "pr://agent",
        "pr://12/files",
        "issue://12/diff",
        "pr://-x/y/1",
        "pr://a/b/c",
        "pr://a/$(b)/1",
    ] {
        let error = Address::parse(wrong).expect_err(wrong).to_string();
        assert!(error.contains("<owner>/<repository>/<number>"), "{error}");
    }
}

fn pull() -> serde_json::Value {
    json!({
        "number": 12, "title": "Fix it", "state": "OPEN", "isDraft": true, "url": "https://example.com/12",
        "author": {"login": "ann"}, "createdAt": "2026-12-21T10:00:00Z", "baseRefName": "dev",
        "headRefName": "fix/it", "additions": 5, "deletions": 2, "changedFiles": 3,
        "labels": [{"name": "bug"}], "body": "Why.\n", "reviewDecision": "CHANGES_REQUESTED",
        "mergeable": "MERGEABLE",
        "comments": [{"author": {"login": "bob"}, "body": "Thanks", "createdAt": "2026-12-22T10:00:00Z"}],
        "reviews": [
            {"author": {"login": "cat"}, "body": "", "state": "COMMENTED", "submittedAt": null},
            {"author": {"login": "cat"}, "body": "Please test", "state": "CHANGES_REQUESTED",
             "submittedAt": "2026-12-22T11:00:00Z"}
        ],
        "files": [{"path": "a.rs", "additions": 5, "deletions": 2}],
        "statusCheckRollup": [
            {"name": "Lint", "workflowName": "CI", "status": "COMPLETED", "conclusion": "SUCCESS"},
            {"name": "Build", "workflowName": "CI", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://example.com/b"},
            {"name": "Test", "workflowName": "CI", "status": "IN_PROGRESS", "conclusion": ""},
            {"context": "deploy", "state": "ERROR", "targetUrl": "https://example.com/d"}
        ]
    })
}

#[test]
fn a_pull_request_shows_its_state_and_what_still_blocks_it() {
    let text = pull_text(&parse(&pull().to_string()).expect("the answer of gh"));
    let expected = [
        "# Pull request #12: Fix it\n\nopen, by @ann on 2026-12-21\nfix/it into dev, +5 -2 in 3 files, draft\n",
        "Labels: bug\nhttps://example.com/12\nReview: changes requested\nMergeable: mergeable\n",
        "Checks: 1 of 4 passed\n- failed: CI Build https://example.com/b\n- running: CI Test \n- failed:  deploy https://example.com/d\n\nWhy.\n",
        "a.rs +5 -2\nand 2 more\n",
        "\n## Comments\n\n### @bob on 2026-12-22\n\nThanks\n",
        "\n## Reviews\n\n### @cat, changes requested 2026-12-22\n\nPlease test\n",
    ];
    for part in expected {
        assert!(text.contains(part), "{part}\n--- is missing in\n{text}");
    }
    assert!(text.starts_with(ORIGIN) && !text.contains("commented"), "{text}");
}

const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\n-old\n+new\ndiff --git a/src/a.rs.txt b/src/a.rs.txt\n+text\ndiff --git a/docs/x.md b/docs/x.md\n+doc\n";

#[test]
fn a_diff_can_be_read_for_one_file_or_folder() {
    let part = |path: &str| changes_of(DIFF, path).expect(path);
    assert_eq!(part("src/a.rs"), "diff --git a/src/a.rs b/src/a.rs\n-old\n+new\n");
    assert!(part("src").contains("+new\n") && part("src").ends_with("+text\n"));
    let error = changes_of(DIFF, "src/b.rs").expect_err("not changed").to_string();
    assert!(
        error.ends_with("it changes src/a.rs, src/a.rs.txt, docs/x.md"),
        "{error}"
    );
}

struct Path(Option<std::ffi::OsString>);

impl Drop for Path {
    fn drop(&mut self) {
        if let Some(old) = self.0.take() {
            crate::env::set_var("PATH", old);
        }
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_read_asks_gh_and_passes_its_error_on() {
    // The stand-in is a shell script.
    if !horon_agent_platform::term::shell_is_posix() {
        return;
    }
    let _lock = crate::storage::lock_test_env();
    let folder = tempfile::tempdir().expect("temp dir");
    let script = folder.path().join("gh");
    let answers = format!(
        "#!/bin/sh\ncase \"$*\" in\n\
         'pr view 12 --json='*' --repo=a/b') cat <<'END'\n{}\nEND\n;;\n\
         'api --paginate repos/a/b/pulls/12/comments'*) echo '[{{\"path\":\"a.rs\",\"line\":3,\"user\":{{\"login\":\"cat\"}},\"body\":\"Why?\"}}][{{\"path\":\"b.rs\",\"line\":null,\"user\":null,\"body\":\"Old\"}}]' ;;\n\
         *) echo \"no such thing: $*\" >&2; exit 1 ;;\nesac\n",
        pull()
    );
    std::fs::write(&script, answers).expect("the stand-in");
    let made = std::process::Command::new("chmod").arg("755").arg(&script).status();
    assert!(made.expect("chmod runs").success());
    let old = std::env::var_os("PATH").expect("a PATH");
    let mut folders = vec![folder.path().to_path_buf()];
    folders.extend(std::env::split_paths(&old));
    let _path = Path(Some(old));
    crate::env::set_var("PATH", std::env::join_paths(folders).expect("a PATH"));

    let ctx = ToolContext {
        session_id: "read-github-tests".to_string(),
        message_id: "message".to_string(),
        tool_call_id: "call".to_string(),
        working_dir: Some(folder.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    let read = crate::tool::read::ReadTool::new();
    let shown = read
        .execute(json!({"file_path": "pr://a/b/12"}), ctx.clone())
        .await
        .expect("read")
        .output;
    assert!(
        shown.contains("### a.rs:3, @cat\n") && shown.contains("### b.rs (outdated), @\n"),
        "{shown}"
    );
    let line = read
        .execute(json!({"file_path": "pr://a/b/12:3"}), ctx.clone())
        .await
        .expect("a line")
        .output;
    assert!(
        line.contains("# Pull request #12: Fix it") && !line.contains("Thanks"),
        "{line}"
    );
    let error = read
        .execute(json!({"file_path": "issue://9"}), ctx)
        .await
        .expect_err("no such issue");
    assert!(error.to_string().contains("no such thing: issue view 9"), "{error}");
}
