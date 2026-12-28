//! `/exit`, `/keys` and `/help <command>`, as the interface answers them.
//!
//! Every test types a line into a real [`App`], so the resolution, the handler
//! and the line it leaves behind are exercised together; the registry it reads
//! points at temporary directories, never the user's own command folder.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::app::{Action, App};
use crate::transcript::Item;

/// A registry over an empty temporary user directory and project directory.
fn registry() -> (tempfile::TempDir, tempfile::TempDir, Registry) {
    let user = tempfile::tempdir().expect("a user command directory");
    let project = tempfile::tempdir().expect("a project directory");
    let mut state = Registry::new(user.path().to_path_buf());
    state.sync(Some(project.path()));
    (user, project, state)
}

/// An app whose registry is handed to it, so no real home directory is read.
fn app_with(state: Registry) -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), receiver);
    app.commands = state;
    app
}

/// A registry pointed at a fresh project, with both directories returned so the
/// caller can write into them before loading.
fn app_fixture() -> (tempfile::TempDir, tempfile::TempDir, App) {
    let (user, project, state) = registry();
    (user, project, app_with(state))
}

/// Type a whole line and press Enter, as a user would.
fn type_line(app: &mut App, text: &str) -> Option<Action> {
    for character in text.chars() {
        let key = KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE);
        assert!(app.on_key(key).is_none(), "typing a character produced an action");
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

/// The last line a typed command left in the transcript.
fn last_line(app: &App) -> String {
    match app.transcript.items().last() {
        Some(Item::Notice(text)) | Some(Item::Warning(text)) => text.clone(),
        other => panic!("expected a notice or a warning, got {other:?}"),
    }
}

/// An app attached to `session` on this client's own harness, with
/// `/artifact` pointed at a temporary store.
fn artifact_app(session: &str) -> (tempfile::TempDir, App) {
    let (_user, _project, mut app) = app_fixture();
    let root = tempfile::tempdir().expect("an artifact root");
    app.artifacts_dir = root.path().to_path_buf();
    app.session_id = Some(session.to_string());
    app.workspace_is_local = true;
    (root, app)
}

/// Write one artifact into the store under `root`, as the harness does.
fn write_artifact(root: &Path, session: &str, name: &str, text: &str) -> std::path::PathBuf {
    let directory = root.join(session);
    std::fs::create_dir_all(&directory).expect("a session store");
    let path = directory.join(name);
    std::fs::write(&path, text).expect("an artifact");
    path
}

#[test]
fn builtin_artifact_refuses_another_sessions_remote_paths_and_stale_ids() {
    let (root, mut app) = artifact_app("session_a");
    write_artifact(root.path(), "session_b", "3.bash.log", "not this session");

    // The id exists, but only in the other session's store.
    assert_eq!(type_line(&mut app, "/artifact artifact://3"), None);
    assert!(
        last_line(&app).contains("not in this session's store"),
        "a foreign id resolved: {}",
        last_line(&app)
    );

    // A session prefix is not part of an address this client reads.
    assert_eq!(type_line(&mut app, "/artifact session_b:3"), None);
    assert!(
        last_line(&app).contains("not an artifact id"),
        "a session-qualified id was not refused: {}",
        last_line(&app)
    );

    assert_eq!(type_line(&mut app, "/artifact https://example.com/output.log"), None);
    assert!(
        last_line(&app).contains("not an artifact address"),
        "a remote address was not refused: {}",
        last_line(&app)
    );

    assert_eq!(type_line(&mut app, "/artifact /etc/passwd"), None);
    assert!(
        last_line(&app).contains("not an artifact address"),
        "a path was not refused: {}",
        last_line(&app)
    );
}

#[test]
fn keys_with_a_text_shows_the_action_names_of_the_file() {
    let (_user, _project, mut app) = app_fixture();
    type_line(&mut app, "/keys");
    assert!(last_line(&app).contains("keybindings.toml"), "{}", last_line(&app));
    type_line(&mut app, "/keys Send the");
    let found = last_line(&app);
    assert!(found.contains("app.submit = enter, alt+s"), "{found}");
    assert!(!found.contains("app.cancel"), "{found}");
    type_line(&mut app, "/keys nothing-like-it");
    assert!(last_line(&app).contains("no key matches `nothing-like-it`"));
}

#[test]
fn a_mistyped_command_names_the_one_that_was_meant() {
    let (_user, _project, mut app) = app_fixture();
    for (typed, meant) in [
        ("/hepl", "/help"),
        ("/help reusme", "/resume"),
        ("/help expo", "/export"),
        ("/help revw", "/review"),
        ("/theme", "/settings"),
        ("/rewind", "/fork"),
        ("/cost", "/stats"),
        ("/status", "/session"),
    ] {
        type_line(&mut app, typed);
        let line = last_line(&app);
        assert!(line.contains(&format!("Did you mean `{meant}`?")), "{typed}: {line}");
    }
    type_line(&mut app, "/something-else");
    assert!(!last_line(&app).contains("Did you mean"), "{}", last_line(&app));
}

#[test]
fn a_line_that_starts_with_a_path_is_a_message() {
    let (_user, project, mut app) = app_fixture();
    app.commands.set_skills(vec![Skill {
        name: "dir/notes".to_string(),
        description: "nested skill".to_string(),
    }]);
    let file = project.path().join("notes.txt");
    for line in [
        format!("{} summarize this", file.display()),
        "/no/such/file.txt".to_string(),
        "/Users/me/My\\ File.png look".to_string(),
    ] {
        if line.starts_with('/') {
            assert_eq!(app.commands.resolve(&line), Invocation::Message(line.clone()), "{line}");
        }
    }
    // Single-segment typos and root directory names (e.g. /bin, 1 edit from /pin)
    // must remain command errors rather than being sent as plain messages.
    assert!(matches!(app.commands.resolve("/hepl"), Invocation::Error(_)));
    assert!(matches!(app.commands.resolve("/bin"), Invocation::Error(_)));

    let mut popup = crate::help::SlashPopup::new();
    popup.sync(&app.commands, "/no/such/file.txt");
    assert!(!popup.is_open());
    assert!(popup.empty().is_none());
    // A dragged path that overlaps a slash-named skill must not open the popup
    // and let Enter overwrite the path.
    popup.sync(&app.commands, "/dir/notes");
    assert!(!popup.is_open());
    assert!(popup.empty().is_none());
    // Explicit `/skill:` addresses with slashes still report empty when unknown.
    popup.sync(&app.commands, "/skill:dir/nonexistent");
    assert_eq!(popup.empty(), Some(crate::help::Empty::Commands));
    popup.sync(&app.commands, "/zzzz");
    assert!(popup.empty().is_some());
}
