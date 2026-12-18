use super::tests::{ConfigHome, make_ctx};
use super::*;

#[tokio::test]
async fn seen_line_guard_requires_current_read_and_preserves_crlf() {
    let _lock = crate::storage::lock_test_env();
    let _config = ConfigHome::with_config("[tools]\nenforce_seen_line_guard = true\nread_dedup = false\n");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.txt");
    std::fs::write(&file, "first\r\nneedle\r\nlast\r\n").unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    let editor = super::super::edit::EditTool::new();
    let reader = ReadTool::new();
    let edit = || {
        editor.execute(
            json!({"file_path":"sample.txt", "old_string":"needle", "new_string":"updated"}),
            ctx.clone(),
        )
    };
    let read_line = |line| {
        reader.execute(
            json!({"file_path":"sample.txt", "start_line":line, "end_line":line}),
            ctx.clone(),
        )
    };

    read_line(1).await.unwrap();
    let unread = edit().await.unwrap_err().to_string();
    assert!(unread.contains("lines 2-2: unread lines"), "{unread}");
    assert_eq!(std::fs::read(&file).unwrap(), b"first\r\nneedle\r\nlast\r\n");

    read_line(2).await.unwrap();
    std::fs::write(&file, "changed\r\nneedle\r\nlast\r\n").unwrap();
    let stale = edit().await.unwrap_err().to_string();
    assert!(stale.contains("lines 2-2: stale read"), "{stale}");
    assert_eq!(std::fs::read(&file).unwrap(), b"changed\r\nneedle\r\nlast\r\n");

    read_line(2).await.unwrap();
    edit().await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"changed\r\nupdated\r\nlast\r\n");
}
