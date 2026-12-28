use super::*;
use std::process::Command;

fn bytes(text: &str) -> FileContent {
    FileContent::Bytes(text.as_bytes().to_vec())
}

#[tokio::test]
async fn a_shorter_text_leaves_nothing_of_the_longer_one() {
    let root = tempfile::tempdir().expect("temp dir");
    let path = root.path().join("new/folder/file.txt");
    let created = replace(&path, b"a long first text", None).await.expect("create");
    assert_eq!(created.before, FileContent::Absent);
    let changed = replace(&path, b"short", None).await.expect("overwrite");
    assert_eq!(changed.before, bytes("a long first text"));
    assert_eq!(std::fs::read(&path).expect("read"), b"short");
}

#[tokio::test]
async fn a_file_that_cannot_be_opened_is_named_and_untouched() {
    let root = tempfile::tempdir().expect("temp dir");
    let path = root.path().join("read-only.txt");
    std::fs::write(&path, "kept").expect("seed");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).expect("read-only");
    let error = replace(&path, b"lost", None).await.expect_err("read-only");
    assert!(
        error.to_string().contains("read-only.txt"),
        "the message names the file: {error}"
    );
    assert_eq!(std::fs::read(&path).expect("read"), b"kept");
}

const CHILD: &str = "HORON_AGENT_TEST_FILE_WRITE_TARGET";
const OLD: usize = 20_000;

/// Runs in a child that may not write past 64 KB into one file, which is how a
/// full disk or a spent quota looks to the writer.
#[test]
fn a_write_that_runs_out_of_space_leaves_the_old_file() {
    if let Some(folder) = std::env::var_os(CHILD) {
        let folder = std::path::PathBuf::from(folder);
        let new = vec![b'n'; 1 << 20];
        for name in ["old.txt", "never.txt"] {
            let path = folder.join(name);
            let error = put(&path, &new, &read(&path)).expect_err("the limit was not reached");
            assert!(error.to_string().contains("as it was before"), "{error}");
        }
        return;
    }
    let limited = |command: &str, arguments: &[&std::ffi::OsStr]| {
        let mut shell = Command::new("bash");
        shell
            .arg("-c")
            .arg(format!("ulimit -f 64 && trap '' XFSZ && {command}"));
        shell.args(arguments);
        shell
    };
    // Without a shell that can set the limit there is nothing to run into.
    if !limited("true", &[]).status().is_ok_and(|status| status.success()) {
        return;
    }
    let root = tempfile::tempdir().expect("temp dir");
    std::fs::write(root.path().join("old.txt"), vec![b'o'; OLD]).expect("seed");
    let test = std::env::current_exe().expect("this test binary");
    let name = "tool::file_write::tests::a_write_that_runs_out_of_space_leaves_the_old_file";
    let output = limited(
        "exec \"$0\" --exact \"$1\"",
        &[test.as_os_str(), std::ffi::OsStr::new(name)],
    )
    .env(CHILD, root.path())
    .output()
    .expect("run the limited child");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && report.contains("1 passed"), "{report}");
    assert_eq!(
        std::fs::read(root.path().join("old.txt")).expect("old file"),
        vec![b'o'; OLD]
    );
    assert!(
        !root.path().join("never.txt").exists(),
        "a new file is not left half written"
    );
}

#[tokio::test]
async fn a_file_in_another_encoding_is_named_with_the_way_on() {
    let root = tempfile::tempdir().expect("temp dir");
    let path = root.path().join("latin.txt");
    std::fs::write(&path, b"caf\xe9\n").expect("seed");
    let error = tokio::fs::read_to_string(&path).await.expect_err("not UTF-8");
    let told = unreadable_text("latin.txt", &error).to_string();
    assert!(
        told.starts_with("latin.txt is not UTF-8 text") && told.contains("iconv"),
        "{told}"
    );
}

#[tokio::test]
async fn non_regular_files_fail_immediately_without_blocking() {
    let root = tempfile::tempdir().expect("temp dir");
    let fifo = root.path().join("pipe.rs");
    let created = Command::new("mkfifo").arg(&fifo).status();
    if !created.is_ok_and(|status| status.success() && fifo.exists()) {
        return;
    }

    let read_err = read_regular_text(&fifo).await.expect_err("FIFO read must fail");
    assert!(
        read_err.to_string().contains("not a regular file"),
        "unexpected read error: {read_err}"
    );
    let bytes_err = read_regular_bytes(&fifo).await.expect_err("FIFO byte read must fail");
    assert!(
        bytes_err.to_string().contains("not a regular file"),
        "unexpected byte read error: {bytes_err}"
    );
    let write_err = replace(&fifo, b"hi", None).await.expect_err("FIFO write must fail");
    assert!(
        write_err.to_string().contains("not a regular file"),
        "unexpected write error: {write_err}"
    );
    assert_eq!(super::super::generated_guard::refusal(&fifo, "pipe.rs"), None);
}

#[tokio::test]
async fn dangling_symlink_is_reported_unreadable_and_refused_on_replace() {
    let root = tempfile::tempdir().expect("temp dir");
    let missing = root.path().join("outside_target.txt");
    let link = root.path().join("dangling.txt");
    let linked = Command::new("ln")
        .args(["-s", missing.to_str().unwrap(), link.to_str().unwrap()])
        .status();
    if !linked.is_ok_and(|status| status.success()) {
        return;
    }

    assert!(
        matches!(read(&link), FileContent::Unreadable { ref reason } if reason.contains("dangling")),
        "read must not treat a dangling symlink as absent: {:?}",
        read(&link)
    );
    let err = replace(&link, b"payload", None)
        .await
        .expect_err("replace must refuse a dangling symlink");
    assert!(
        format!("{err:#}").contains("dangling symbolic link"),
        "unexpected error: {err:#}"
    );
    assert!(
        !missing.exists(),
        "replace must never create the target of a dangling symlink"
    );
}
