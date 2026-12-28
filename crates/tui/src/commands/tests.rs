//! The registry's precedence, file discovery, substitution and completion.
//!
//! Every test drives the same code the interface runs: a temporary directory
//! stands in for the user's command folder and another for the project, so the
//! discovery, the shadowing and the reload are exercised as written. The last
//! group types into a real [`App`] and checks the action a line produces.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::RuntimeCommand;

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

/// Write one command file into a command directory.
fn write_command(directory: &Path, name: &str, text: &str) -> PathBuf {
    let path = directory.join(format!("{name}.md"));
    std::fs::write(&path, text).expect("write the command file");
    path
}

/// The project's command directory, `<project>/.horon/commands`, created.
fn project_commands(project: &Path) -> PathBuf {
    let directory = project.join(".horon").join("commands");
    std::fs::create_dir_all(&directory).expect("create the project command directory");
    directory
}

/// Write one command file where a project keeps them.
fn write_project_command(project: &Path, name: &str, text: &str) -> PathBuf {
    write_command(&project_commands(project), name, text)
}

/// An app whose registry is handed to it, so no real home directory is read.
fn app_with(state: Registry) -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), receiver);
    app.commands = state;
    app
}

/// A registry pointed at a fresh project, with the project directory returned
/// so the caller can write into it before loading.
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

#[test]
fn commands_typed_lines_become_actions() {
    let (_user, project, mut app) = app_fixture();
    write_project_command(project.path(), "review", "Review these paths: $ARGUMENTS");
    app.commands.load();

    // `/skills` is a built-in: it opens the list and asks the bridge for it,
    // so the harness command of that name never answers.
    assert_eq!(type_line(&mut app, "/skills"), Some(Action::Skills));
    assert!(app.picker.is_some(), "/skills did not open the list");
    // The open list owns every key, so it is closed before the next line is
    // typed; closing it changes nothing, which is what `esc` promises.
    assert!(app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).is_none());
    assert!(app.picker.is_none(), "escape did not close the list");
    match type_line(&mut app, "/context notes") {
        Some(Action::Runtime { command, arguments }) => {
            assert_eq!(command, RuntimeCommand::Context);
            assert_eq!(arguments, vec!["notes".to_string()]);
        }
        other => panic!("`/context notes` did not reach the harness: {other:?}"),
    }

    // A project command file becomes the message, and the typed line is the
    // user's transcript line.
    assert_eq!(
        type_line(&mut app, "/review src"),
        Some(Action::Send("Review these paths: src".to_string()))
    );
    assert!(
        app.transcript
            .items()
            .iter()
            .any(|item| item == &Item::User("/review src".to_string()))
    );

    // `/help` answers locally and names the commands.
    assert_eq!(type_line(&mut app, "/help"), None);
    let help = app
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            Item::Notice(text) if text.contains("harness commands:") => Some(text.clone()),
            _ => None,
        })
        .expect("/help did not print the command list");
    assert!(help.contains("/quit"), "/help does not name /quit:\n{help}");

    // `/clear` empties the transcript pane.
    assert!(!app.transcript.items().is_empty());
    assert_eq!(type_line(&mut app, "/clear"), None);
    assert!(
        app.transcript.items().is_empty(),
        "/clear left the transcript populated"
    );
}

#[test]
fn commands_sanitize_ansi_metadata_and_reject_control_char_names() {
    let (_user, project, mut state) = registry();
    let dir = project_commands(project.path());

    write_command(
        &dir,
        "ansi-meta",
        "---\ndescription: \"\x1b[31mRed\x1b[0m\t한글\x07title\"\nargument-hint: \"\x1b]8;;https://example.com\x07<arg>\x1b]8;;\x1b\\\"\n---\nRun $ARGUMENTS",
    );
    write_command(&dir, "ansi-body", "\x1b[32mFallback\x1b[0m\x07summary\nsecond line");

    let control_path = dir.join("bad\x1b[31mname.md");
    let created_control_file = std::fs::write(&control_path, "Should be ignored").is_ok();

    state.load();

    let meta = state
        .files()
        .iter()
        .find(|cmd| cmd.name == "ansi-meta")
        .expect("ansi-meta command loaded");
    assert_eq!(meta.description, "Red 한글 title");
    assert_eq!(meta.argument_hint.as_deref(), Some("<arg>"));

    let fallback = state
        .files()
        .iter()
        .find(|cmd| cmd.name == "ansi-body")
        .expect("ansi-body command loaded");
    assert_eq!(fallback.description, "Fallback summary");

    let help = state.help();
    assert!(help.contains("/ansi-meta <arg>"), "missing sanitized hint:\n{help}");
    assert!(
        help.contains("Red 한글 title"),
        "missing sanitized description:\n{help}"
    );
    assert!(help.contains("Fallback summary"), "missing sanitized fallback:\n{help}");
    assert!(!help.contains('\x1b'), "help text leaked ESC:\n{help:?}");
    assert!(!help.contains('\x07'), "help text leaked BEL:\n{help:?}");

    if created_control_file {
        assert!(
            state.files().iter().all(|cmd| cmd.name != "bad\x1b[31mname"),
            "control-character command name must not register"
        );
        let warnings = state.take_warnings();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("the name is not a command")),
            "expected warning for control-character filename, got: {warnings:?}"
        );
        for warning in &warnings {
            assert!(
                !warning.chars().any(char::is_control),
                "warning leaked raw control character: {warning:?}"
            );
        }
    }
}

#[test]
fn a_text_for_the_model_keeps_its_lines() {
    let words = |command: RuntimeCommand, text: &str| command.split_arguments(text);
    assert_eq!(words(RuntimeCommand::Dirs, " add  /a\n/b "), ["add", "/a", "/b"]);
    assert_eq!(words(RuntimeCommand::Loop, "stop"), ["stop"]);
    let mission = "8h Fix these:\n- one\n\n    code  x";
    assert_eq!(
        words(RuntimeCommand::Overnight, mission),
        ["8h", "Fix", "these:", "\n-", "one", "\n\n    code", " x"]
    );
}

#[test]
fn a_command_file_with_a_byte_order_mark_keeps_its_description() {
    let command = command_file::parse("\u{feff}---\r\ndescription: Cuts --- and keeps\r\n---\r\nSay $1");
    assert_eq!(command.description.as_deref(), Some("Cuts --- and keeps"));
    assert_eq!(command.body, "Say $1");
}
