//! The local shell: how `!` and `!!` resolve, what they run, and what the
//! transcript keeps.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::Registry;
use super::shell;
use crate::app::App;
use crate::transcript::Item;

/// The local shell has one command at a time, so the tests that run one take
/// turns; the resolver test reads no global state and does not.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// An app whose registry never reads a real command directory.
fn app_in(directory: &Path) -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("test".to_string(), receiver);
    app.commands = Registry::new(directory.join("commands"));
    app.cwd = Some(directory.display().to_string());
    app
}

/// Every notice and warning in the transcript, one per line.
fn shown(app: &App) -> String {
    app.transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::Notice(text) | Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Start the pending command and wait for the event loop to collect it.
fn settle(app: &mut App) {
    shell::start_pending();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if shell::drain(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the local command did not finish");
}

#[test]
fn a_local_command_runs_once_and_keeps_its_output() {
    let _serial = serial();
    let directory = tempfile::tempdir().expect("a working directory");
    let mut app = app_in(directory.path());
    let action = app.submit("!echo once>once.txt&& echo printed");
    assert!(action.is_none(), "a local command must not ask the bridge to send");
    assert!(app.in_flight.is_none());
    assert!(app.queue.is_empty());

    // The header is recorded before the command starts, so the location is on
    // screen even while the worker is still running.
    let before = shown(&app);
    assert!(
        before.contains("local shell · "),
        "the location line is missing: {before}"
    );
    assert!(before.contains("runs in this terminal, not the agent session"));
    assert!(before.contains("$ echo once"));

    settle(&mut app);
    let written = std::fs::read_to_string(directory.path().join("once.txt")).expect("the fixture ran");
    assert_eq!(written.lines().collect::<Vec<_>>(), vec!["once"]);

    let after = shown(&app);
    assert!(
        after.contains("local shell output:\nprinted"),
        "the output block is missing: {after}"
    );
    assert!(after.contains("local shell: exit 0"));
    assert!(app.in_flight.is_none());
    assert!(app.queue.is_empty());
}

#[test]
fn the_excluded_form_keeps_neither_the_command_nor_its_output() {
    let _serial = serial();
    let directory = tempfile::tempdir().expect("a working directory");
    let mut app = app_in(directory.path());
    assert!(app.submit("!!echo secret-token > excluded.txt").is_none());
    settle(&mut app);

    let written = std::fs::read_to_string(directory.path().join("excluded.txt")).expect("the fixture ran");
    assert!(written.contains("secret-token"), "the command did not run");

    let after = shown(&app);
    assert!(!after.contains("secret-token"), "the output was kept: {after}");
    assert!(!after.contains("excluded.txt"), "the command was kept: {after}");
    assert!(after.contains("local shell (excluded)"));
    assert!(after.contains("the command and its output were not kept"));
    assert!(after.contains("exit 0"));
}

#[test]
fn local_shell_strips_ansi_escapes_without_parameter_garbage() {
    let _serial = serial();
    let directory = tempfile::tempdir().expect("a working directory");
    let mut app = app_in(directory.path());
    app.language = horon_agent_tool_types::Language::Ko;

    assert!(app.submit("!printf '\\033[32m초록한글\\033[0m\\n'").is_none());
    settle(&mut app);

    let after = shown(&app);
    assert!(
        after.contains("로컬 셸 출력:\n초록한글\n로컬 셸: exit 0"),
        "expected clean ANSI-stripped output without [32m/[0m garbage: {after}"
    );
}

#[test]
fn esc_stops_a_running_local_command() {
    let _serial = serial();
    let directory = tempfile::tempdir().expect("a working directory");
    let mut app = app_in(directory.path());
    let esc = crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Esc, crossterm::event::KeyModifiers::NONE);
    assert!(app.submit("!echo begun&& sleep 9").is_none());
    shell::start_pending();
    assert!(app.on_key(esc).is_none());
    let started = Instant::now();
    settle(&mut app);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the command was not stopped"
    );
    assert!(shown(&app).ends_with("local shell: stopped"), "{}", shown(&app));

    // The next one is not stopped by the key pressed before.
    assert!(app.submit("!echo again").is_none());
    settle(&mut app);
    assert!(shown(&app).ends_with("local shell: exit 0"), "{}", shown(&app));
}
