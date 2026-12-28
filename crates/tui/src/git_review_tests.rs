//! `/diff` and `/commit`, driven through a real `App` and a real repository.
//!
//! Every test makes its own work tree in a temporary directory, with its own
//! identity, no hooks and no signing, so what it proves is this client's
//! behaviour and not the machine's git configuration. The lines are typed into
//! the app, so the resolver, the command and the text it leaves are exercised
//! together, and the assertions read the work tree back with git instead of
//! trusting the line the client printed.

use std::path::Path;
use std::process::Command;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::App;
use crate::transcript::Item;

/// A work tree this test owns, and an app attached to it.
struct Fixture {
    dir: tempfile::TempDir,
    _hooks: tempfile::TempDir,
    app: App,
}

impl Fixture {
    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// A line that is exactly what git says now.
    fn head(&self) -> String {
        git(self.path(), &["rev-parse", "HEAD"])
    }

    /// The staged paths, one per line.
    fn staged(&self) -> String {
        git(self.path(), &["diff", "--cached", "--name-only"])
    }

    /// The modified paths git has not been asked to stage.
    fn unstaged(&self) -> String {
        git(self.path(), &["diff", "--name-only"])
    }
}

/// Run one git command and return its standard output.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        // The test's own environment must not redirect git at another
        // repository, exactly as the client's environment must not.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed for {}:\n{}\n{}",
        dir.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Write one file into the work tree, with no line-ending translation.
fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("the file's directory");
    }
    std::fs::write(path, text).expect("write a file");
}

/// An app attached to `dir`, as a local session would be.
fn app_for(dir: &Path) -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), receiver);
    app.cwd = Some(dir.display().to_string());
    app.workspace_known = true;
    app.workspace_is_local = true;
    app
}

/// A repository with one commit (`a.txt` and `c.txt`) and no hooks.
fn fixture() -> Fixture {
    let (dir, hooks) = blank();
    write(dir.path(), "a.txt", "one\n");
    write(dir.path(), "c.txt", "one\n");
    git(dir.path(), &["add", "--", "a.txt", "c.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    let app = app_for(dir.path());
    Fixture {
        dir,
        _hooks: hooks,
        app,
    }
}

/// An initialised work tree whose configuration cannot reach this machine's
/// hooks, signing keys or identity.
fn blank() -> (tempfile::TempDir, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a workspace");
    let hooks = tempfile::tempdir().expect("an empty hooks directory");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let hooks_path = hooks.path().to_str().expect("a UTF-8 hooks path");
    for (key, value) in [
        ("user.name", "git review test"),
        ("user.email", "git-review@example.invalid"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("core.fsmonitor", "false"),
        ("core.hooksPath", hooks_path),
        ("gc.auto", "0"),
    ] {
        git(dir.path(), &["config", key, value]);
    }
    (dir, hooks)
}

/// Type a whole line and press Enter, as a user would.
fn type_line(app: &mut App, text: &str) -> Option<crate::app::Action> {
    for character in text.chars() {
        let key = KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE);
        assert!(app.on_key(key).is_none(), "typing a character produced an action");
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

/// The last line the transcript holds.
fn last_line(app: &App) -> String {
    match app.transcript.items().last() {
        Some(Item::Notice(text)) | Some(Item::Warning(text)) => text.clone(),
        other => panic!("expected a notice or a warning, got {other:?}"),
    }
}

#[test]
fn commit_previews_the_exact_staged_files_and_commits_only_them() {
    let mut fixture = fixture();
    let before = fixture.head();
    write(fixture.path(), "a.txt", "one\ntwo\n");
    write(fixture.path(), "b.txt", "new\n");
    git(fixture.path(), &["add", "--", "a.txt", "b.txt"]);
    write(fixture.path(), "c.txt", "one\nthree\n");

    assert_eq!(type_line(&mut fixture.app, "/commit add the second file"), None);
    let preview = last_line(&fixture.app);
    assert!(
        preview.contains("staged, exactly these 2 file(s)"),
        "the set is counted:\n{preview}"
    );
    assert!(preview.contains("M  a.txt"), "the modified path is listed:\n{preview}");
    assert!(preview.contains("A  b.txt"), "the added path is listed:\n{preview}");
    assert!(
        !preview.contains("c.txt"),
        "an unstaged edit is not in the reviewed set:\n{preview}"
    );
    assert!(
        preview.contains("nothing was committed yet"),
        "the preview claims nothing was committed:\n{preview}"
    );
    assert!(
        preview.contains("tree "),
        "the preview names the tree the approval covers:\n{preview}"
    );
    assert!(
        preview.contains("hooks are not run"),
        "the preview says the commit is made without the repository's hooks:\n{preview}"
    );
    assert_eq!(fixture.head(), before, "the preview committed something");

    assert_eq!(type_line(&mut fixture.app, "/commit --yes"), None);
    let done = last_line(&fixture.app);
    assert!(
        done.contains("committed ") && done.contains("add the second file"),
        "the commit is reported with its subject:\n{done}"
    );
    assert!(done.contains("not pushed"), "the client never pushes:\n{done}");
    assert_ne!(fixture.head(), before, "the commit did not move HEAD");

    // Exactly the reviewed files are in the commit; the unstaged edit is not.
    let committed = git(fixture.path(), &["show", "--name-only", "--format=", "HEAD"]);
    let mut names: Vec<&str> = committed.lines().filter(|line| !line.is_empty()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a.txt", "b.txt"], "the commit holds the reviewed set");
    assert_eq!(fixture.staged(), "", "nothing is left staged");
    assert_eq!(fixture.unstaged(), "c.txt", "the unstaged edit is still unstaged");
    assert_eq!(
        git(fixture.path(), &["log", "-1", "--format=%s"]),
        "add the second file",
        "the message is stored as reviewed"
    );
}

#[test]
fn a_file_staged_after_the_review_refuses_the_commit() {
    let mut fixture = fixture();
    let before = fixture.head();
    write(fixture.path(), "a.txt", "one\ntwo\n");
    git(fixture.path(), &["add", "--", "a.txt"]);

    assert_eq!(type_line(&mut fixture.app, "/commit stage the second"), None);
    // Something else writes to the index between the two lines: a second
    // terminal, an editor's git plugin, or the user in another shell.
    write(fixture.path(), "b.txt", "new\n");
    git(fixture.path(), &["add", "--", "b.txt"]);

    assert_eq!(type_line(&mut fixture.app, "/commit --yes"), None);
    let refused = last_line(&fixture.app);
    assert!(
        refused.contains("the staged index changed after review"),
        "the refusal names what moved:\n{refused}"
    );
    assert!(
        refused.contains("/commit <message>") && refused.contains("/diff staged"),
        "the refusal shows the refresh path:\n{refused}"
    );
    assert_eq!(fixture.head(), before, "a refused commit moved HEAD");
    assert_eq!(
        fixture.staged(),
        "a.txt\nb.txt",
        "both staged paths are still staged, none of them committed"
    );
    // The review is spent: a second confirmation has nothing to confirm.
    assert_eq!(type_line(&mut fixture.app, "/commit --yes"), None);
    assert!(
        last_line(&fixture.app).contains("no staged set was reviewed"),
        "a stale review does not stay confirmable"
    );
    assert_eq!(fixture.head(), before);
}

#[test]
fn a_path_that_reads_like_an_option_is_still_only_a_path() {
    let mut fixture = fixture();
    let before = fixture.head();
    // A leading dash and a space: git would read either as an argument if the
    // path were ever assembled into a command line.
    let name = "--amend me.txt";
    write(fixture.path(), name, "trap\n");
    git(fixture.path(), &["add", "--", name]);

    assert_eq!(type_line(&mut fixture.app, "/commit name the file"), None);
    let preview = last_line(&fixture.app);
    assert!(
        preview.contains("A  --amend me.txt"),
        "the path is listed as it is:\n{preview}"
    );
    assert_eq!(type_line(&mut fixture.app, "/commit --yes"), None);
    let done = last_line(&fixture.app);
    assert!(done.contains("name the file"), "the message survived the path:\n{done}");
    assert_ne!(fixture.head(), before);
    assert_eq!(
        git(fixture.path(), &["log", "-1", "--format=%s"]),
        "name the file",
        "the message is the one reviewed, not a flag the path supplied"
    );
    assert_eq!(
        git(fixture.path(), &["show", "--name-only", "--format=", "HEAD"]),
        name,
        "the file is committed under its own name"
    );
}

#[test]
fn diff_and_commit_handle_korean_filenames_symlinks_deleted_dirs_submodules_and_sha256() {
    use horon_agent_tool_types::{Language, LanguageSetting};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut fixture = fixture();
    fixture.app.language_setting = LanguageSetting::Explicit(Language::Ko);
    fixture.app.language = Language::Ko;
    fixture.app.commands.set_language(Language::Ko);

    // Track a Korean file inside a subdirectory and a symlink, then delete the
    // whole subdirectory, add a git submodule, dirty the submodule, and add an
    // untracked Korean file.
    write(fixture.path(), "한글폴더/메모.txt", "첫줄\n");
    if Command::new("ln")
        .args(["-s", "a.txt", fixture.path().join("링크.txt").to_str().unwrap()])
        .status()
        .is_ok_and(|s| s.success())
    {
        git(fixture.path(), &["add", "--", "한글폴더/메모.txt", "링크.txt"]);
    } else {
        git(fixture.path(), &["add", "--", "한글폴더/메모.txt"]);
    }
    git(fixture.path(), &["commit", "-q", "-m", "한글 초기 커밋"]);

    let sub_src = tempfile::tempdir().expect("submodule source");
    let sub_hooks = fixture._hooks.path().to_str().expect("utf8 hooks path");
    git(sub_src.path(), &["init", "-q", "-b", "main"]);
    for (k, v) in [
        ("user.name", "git review test"),
        ("user.email", "git-review@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", sub_hooks),
    ] {
        git(sub_src.path(), &["config", k, v]);
    }
    write(sub_src.path(), "sub.txt", "v1\n");
    git(sub_src.path(), &["add", "sub.txt"]);
    git(sub_src.path(), &["commit", "-q", "-m", "sub v1"]);
    let sub_url = sub_src.path().to_str().expect("utf8 path");
    git(
        fixture.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub_url,
            "서브모듈",
        ],
    );
    git(fixture.path(), &["commit", "-q", "-m", "서브모듈 추가"]);

    std::fs::remove_dir_all(fixture.path().join("한글폴더")).expect("delete tracked dir");
    git(fixture.path(), &["add", "-A", "한글폴더"]);

    let sub_dir = fixture.path().join("서브모듈");
    for (k, v) in [
        ("user.name", "git review test"),
        ("user.email", "git-review@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", sub_hooks),
    ] {
        git(&sub_dir, &["config", k, v]);
    }
    write(&sub_dir, "sub.txt", "v2\n");
    git(&sub_dir, &["add", "sub.txt"]);
    git(&sub_dir, &["commit", "-q", "-m", "sub v2"]);

    write(fixture.path(), "추적안됨_한글.txt", "임시\n");

    type_line(&mut fixture.app, "/diff");
    let diff_out = last_line(&fixture.app);
    assert!(
        diff_out.contains("한글폴더/메모.txt"),
        "staged deleted Korean file missing:\n{diff_out}"
    );
    assert!(diff_out.contains("서브모듈"), "modified submodule missing:\n{diff_out}");
    assert!(
        diff_out.contains("추적안됨_한글.txt"),
        "untracked Korean file missing:\n{diff_out}"
    );

    // ASCII symbol preset must emit `|` instead of `·` in `/diff` headers and `/commit` review.
    fixture.app.symbols = crate::theme::SymbolPreset::Ascii.symbols();
    type_line(&mut fixture.app, "/diff");
    let ascii_diff = last_line(&fixture.app);
    assert!(
        ascii_diff.contains("diff | "),
        "expected ASCII diff header:\n{ascii_diff}"
    );
    assert!(!ascii_diff.contains('·'), "ASCII /diff leaked middot:\n{ascii_diff}");
    assert!(
        !ascii_diff.contains('…'),
        "ASCII /diff leaked unicode ellipsis:\n{ascii_diff}"
    );
    type_line(&mut fixture.app, "/commit 한글 폴더 삭제");
    let ascii_preview = last_line(&fixture.app);
    assert!(
        !ascii_preview.contains('·') && !ascii_preview.contains('⏎'),
        "ASCII /commit review leaked Unicode chrome:\n{ascii_preview}"
    );
    type_line(&mut fixture.app, "/commit --cancel");
    fixture.app.symbols = crate::theme::SymbolPreset::Unicode.symbols();

    // Large Korean diff exceeding the 256 KiB byte cap must truncate without
    // splitting a multi-byte Hangul character into U+FFFD and honor ASCII ellipsis.
    let big_korean = fixture.dir.path().join("대용량_한글.txt");
    let big_line = format!("{}\n", "한글테스트줄".repeat(30));
    std::fs::write(&big_korean, big_line.repeat(600)).expect("write >256KiB korean file");
    git(fixture.path(), &["add", "대용량_한글.txt"]);
    fixture.app.symbols = crate::theme::SymbolPreset::Ascii.symbols();
    type_line(&mut fixture.app, "/diff staged");
    let big_diff = last_line(&fixture.app);
    assert!(
        big_diff.contains("... diff truncated"),
        "expected ASCII truncated diff notice:\n{}",
        big_diff.chars().take(400).collect::<String>()
    );
    assert!(
        !big_diff.contains('\u{fffd}'),
        "byte-capped Korean diff split a UTF-8 character into U+FFFD"
    );
    assert!(
        !big_diff.contains('…') && !big_diff.contains('·'),
        "ASCII truncated /diff leaked Unicode chrome"
    );
    git(fixture.path(), &["reset", "-q", "HEAD", "--", "대용량_한글.txt"]);
    std::fs::remove_file(&big_korean).expect("cleanup big korean");
    fixture.app.symbols = crate::theme::SymbolPreset::Unicode.symbols();

    let mut terminal = Terminal::new(TestBackend::new(24, 12)).expect("narrow terminal");
    crate::draw(&mut terminal, &mut fixture.app).expect("draw narrow korean diff");
    let frame_text = format!("{}", terminal.backend());
    assert!(!frame_text.trim().is_empty());

    type_line(&mut fixture.app, "/commit 한글 폴더 삭제");
    let preview = last_line(&fixture.app);
    assert!(preview.contains("한글폴더/메모.txt"), "{preview}");
    type_line(&mut fixture.app, "/commit --yes");
    let done = last_line(&fixture.app);
    assert!(done.contains("한글 폴더 삭제"), "{done}");

    // First commit on an unborn SHA-256 repository must succeed (not fail with 40-zero OID).
    let sha256_dir = tempfile::tempdir().expect("sha256 dir");
    let sha256_hooks = tempfile::tempdir().expect("sha256 hooks");
    if Command::new("git")
        .current_dir(sha256_dir.path())
        .args(["init", "-q", "--object-format=sha256", "-b", "main"])
        .status()
        .is_ok_and(|s| s.success())
    {
        let hooks_path = sha256_hooks.path().to_str().unwrap();
        for (k, v) in [
            ("user.name", "git review test"),
            ("user.email", "git-review@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", hooks_path),
        ] {
            git(sha256_dir.path(), &["config", k, v]);
        }
        write(sha256_dir.path(), "처음.txt", "첫 커밋\n");
        git(sha256_dir.path(), &["add", "처음.txt"]);
        let mut sha_app = app_for(sha256_dir.path());
        type_line(&mut sha_app, "/commit initial sha256");
        type_line(&mut sha_app, "/commit --yes");
        let sha_head = git(sha256_dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(sha_head.len(), 64, "SHA-256 commit must land on unborn branch");
    }
}
