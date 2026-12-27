use super::*;
use horon_agent_lsp::ServerSpec;

const PATIENCE: Duration = Duration::from_secs(20);

/// The scripted language server for the Python files below `root`.
fn server(root: &Path, mode: &str) -> &'static ServerSpec {
    let script = root.join("fake_server.py");
    std::fs::write(&script, include_str!("edit_diagnostics_fake_server.py")).expect("the script");
    let python = horon_agent_platform::fs::find_on_path("python3")
        .or_else(|| horon_agent_platform::fs::find_on_path("python"))
        .expect("python");
    let leak = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };
    Box::leak(Box::new(ServerSpec {
        name: "fake",
        program: leak(python.to_string_lossy().into_owned()),
        args: Box::leak(Box::new([
            leak(script.to_string_lossy().into_owned()),
            leak(mode.to_owned()),
        ])),
        extensions: &["py"],
        root_markers: &[],
        watches_disk: false,
    }))
}

pub(crate) async fn start_server(root: &Path) {
    Client::get(server(root, "reports"), root.to_path_buf())
        .await
        .expect("the server");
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
    let found = client.diagnostics(&file, PATIENCE).await.expect("diagnostics").items;
    assert_eq!(
        found.len(),
        2,
        "must not return the initial empty publishDiagnostics clear: {found:?}"
    );
    assert!(found.iter().any(|item| item.message.contains("wrong 한글 오류")));
    assert!(found.iter().any(|item| item.message.contains("odd 경고")));
}

#[tokio::test]
async fn a_report_is_found_however_the_server_writes_its_uri() {
    let folder = tempfile::tempdir().expect("a folder");
    let page = folder.path().join("(auth)").join("[id]@x");
    std::fs::create_dir_all(&page).expect("the page's folder");
    start_server(folder.path()).await;
    let told = change("edit-diagnostics-uri", &page.join("a.py"), "wrong one").await;
    assert!(told.is_some_and(|told| told.contains("  1:1 wrong one\n")));
    forget_session("edit-diagnostics-uri");
}

#[tokio::test]
async fn a_file_without_a_report_is_not_called_clean() {
    let folder = tempfile::tempdir().expect("a folder");
    start_server(folder.path()).await;
    let file = folder.path().join("a.py");
    let client = Client::running(&file).await.expect("the server");
    let soon = Duration::from_millis(300);

    std::fs::write(&file, "silent").expect("the file");
    let error = client.diagnostics(&file, soon).await.expect_err("nothing is known yet");
    assert!(error.to_string().contains("has not reported on"), "{error}");

    std::fs::write(&file, "wrong one").expect("the file");
    let known = client.diagnostics(&file, PATIENCE).await.expect("a report");
    assert!(known.current && known.items.len() == 1, "{known:?}");
    std::fs::write(&file, "silent again").expect("the file");
    let older = client.diagnostics(&file, soon).await.expect("the report before");
    assert!(!older.current && older.items == known.items, "{older:?}");
}

#[tokio::test]
async fn calls_at_the_same_time_share_one_server() {
    let folder = tempfile::tempdir().expect("a folder");
    let (server, root) = (server(folder.path(), "reports"), folder.path().to_path_buf());
    let (one, two, three) = tokio::join!(
        Client::get(server, root.clone()),
        Client::get(server, root.clone()),
        Client::get(server, root.clone()),
    );
    let pids = [one, two, three].map(|client| client.expect("the server").pid());
    assert!(pids.iter().all(|pid| *pid == pids[0]), "{pids:?}");
    let starts = std::fs::read_to_string(root.join("fake_server.py.starts")).expect("the starts");
    assert_eq!(starts, "x");
}

#[tokio::test]
async fn a_server_that_answers_is_asked_instead_of_waited_for() {
    let folder = tempfile::tempdir().expect("a folder");
    let client = Client::get(server(folder.path(), "answers"), folder.path().to_path_buf())
        .await
        .expect("the server");
    let file = folder.path().join("a.py");
    // The second text leaves the errors as they were, so no report follows it.
    for text in ["wrong one", "wrong one\nfine"] {
        std::fs::write(&file, text).expect("the file");
        let known = client.diagnostics(&file, PATIENCE).await.expect("an answer");
        assert!(known.current && known.items.len() == 1, "{text}: {known:?}");
    }
}

#[tokio::test]
async fn an_answer_rests_on_the_other_files_as_they_are_now() {
    let folder = tempfile::tempdir().expect("a folder");
    start_server(folder.path()).await;
    let (used, user) = (folder.path().join("a.py"), folder.path().join("b.py"));
    let client = Client::running(&user).await.expect("the server");
    let write = |file: &Path, text: &str| std::fs::write(file, text).expect("the file");
    write(&used, "has one");
    write(&user, "needs one");
    client.diagnostics(&used, PATIENCE).await.expect("a report");
    assert!(
        client
            .diagnostics(&user, PATIENCE)
            .await
            .expect("a report")
            .items
            .is_empty()
    );

    // Both were written by something that tells the server nothing.
    write(&used, "has two");
    write(&user, "needs two");
    assert!(
        client
            .diagnostics(&user, PATIENCE)
            .await
            .expect("a report")
            .items
            .is_empty()
    );

    // Only the other file: the report about this one is from before that.
    write(&used, "has three");
    let known = client.diagnostics(&user, PATIENCE).await.expect("a report");
    assert!(known.current && known.items.len() == 1, "{known:?}");
}
