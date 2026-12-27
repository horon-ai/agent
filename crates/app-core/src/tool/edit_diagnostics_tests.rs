use super::*;
use horon_agent_lsp::ServerSpec;

const PATIENCE: Duration = Duration::from_secs(20);

/// Start the scripted language server for the Python files below `root`.
pub(crate) async fn start_server(root: &Path) {
    let script = root.join("fake_server.py");
    std::fs::write(&script, include_str!("edit_diagnostics_fake_server.py")).expect("the script");
    let python = horon_agent_platform::fs::find_on_path("python3")
        .or_else(|| horon_agent_platform::fs::find_on_path("python"))
        .expect("python");
    let leak = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };
    let server: &'static ServerSpec = Box::leak(Box::new(ServerSpec {
        name: "fake",
        program: leak(python.to_string_lossy().into_owned()),
        args: Box::leak(Box::new([leak(script.to_string_lossy().into_owned())])),
        extensions: &["py"],
        root_markers: &[],
    }));
    Client::get(server, root.to_path_buf()).await.expect("the server");
}

async fn change(session: &str, file: &Path, text: &str) -> Option<String> {
    std::fs::write(file, text).expect("the file");
    check(session, file, EditDiagnostics::Running);
    settle(session, PATIENCE).await;
    take(session)
}

#[tokio::test]
async fn errors_are_told_when_they_are_new() {
    let folder = tempfile::tempdir().expect("a folder");
    start_server(folder.path()).await;
    let (session, file) = ("edit-diagnostics-new", folder.path().join("a.py"));

    let first = change(session, &file, "wrong one\nodd two").await.expect("an error");
    assert!(
        first.contains(&format!("{}\n  1:1 wrong one\n", file.display())),
        "{first}"
    );
    assert!(!first.contains("odd two"), "a warning was told: {first}");

    // The old error moves down; only the one beside it is news.
    let second = change(session, &file, "\nwrong one\nwrong three")
        .await
        .expect("a new error");
    assert!(second.contains("  3:1 wrong three\n"), "{second}");
    assert!(!second.contains("wrong one"), "told twice: {second}");

    assert_eq!(change(session, &file, "fine").await, None);
    let again = change(session, &file, "wrong one").await.expect("the error is back");
    assert!(again.contains("  1:1 wrong one\n"), "{again}");
    forget_session(session);
}

#[tokio::test]
async fn a_change_starts_no_server() {
    let served = tempfile::tempdir().expect("a folder");
    start_server(served.path()).await;
    let folder = tempfile::tempdir().expect("another folder");
    let file = folder.path().join("a.py");
    assert_eq!(change("edit-diagnostics-elsewhere", &file, "wrong one").await, None);
}

#[tokio::test]
async fn client_diagnostics_waits_past_initial_empty_clear() {
    let folder = tempfile::tempdir().expect("a folder");
    start_server(folder.path()).await;
    let file = folder.path().join("check.py");
    std::fs::write(&file, "wrong 한글 오류\nodd 경고\n").expect("write sample");

    let client = Client::running(&file).await.expect("running fake server");
    let found = client.diagnostics(&file, PATIENCE).await.expect("diagnostics");
    assert_eq!(
        found.len(),
        2,
        "must not return the initial empty publishDiagnostics clear: {found:?}"
    );
    assert!(found.iter().any(|item| item.message.contains("wrong 한글 오류")));
    assert!(found.iter().any(|item| item.message.contains("odd 경고")));
}
