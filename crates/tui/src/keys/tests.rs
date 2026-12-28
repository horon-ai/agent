//! Reading a key name, the default table, and what `keybindings.toml` changes.
//!
//! A test that names a file writes one in a temporary directory and loads it
//! with [`Loader::at`], so the parse, the warnings and the reload all run the
//! same code the interface runs.

use std::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{Action, App};
use crate::prompts::{Prompt, Response};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn modified(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn control(character: char) -> KeyEvent {
    modified(KeyCode::Char(character), KeyModifiers::CONTROL)
}

fn app() -> App {
    let (_sender, receiver) = mpsc::channel();
    App::new("socket · session".to_string(), receiver)
}

#[test]
fn keys_defaults_drive_the_app_and_the_prompt() {
    let mut app = app();
    for character in "hi".chars() {
        app.on_key(key(KeyCode::Char(character)));
    }
    assert_eq!(app.on_key(key(KeyCode::Enter)), Some(Action::Send("hi".into())));
    app.pending_turn = false;
    assert_eq!(app.on_key(control('c')), Some(Action::Quit));
    assert_eq!(app.on_key(control('d')), Some(Action::Quit));

    let mut approval = Prompt::approval("r1".into(), "bash".into());
    assert_eq!(
        approval.on_key(modified(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
        Some(Response::Approval {
            request_id: "r1".into(),
            approved: true,
            always: false
        })
    );
    let mut approval = Prompt::approval("r2".into(), "bash".into());
    assert_eq!(
        approval.on_key(key(KeyCode::Char('a'))),
        Some(Response::Approval {
            request_id: "r2".into(),
            approved: true,
            always: true
        })
    );
    let mut approval = Prompt::approval("r3".into(), "bash".into());
    assert_eq!(
        approval.on_key(key(KeyCode::Char('n'))),
        Some(Response::Approval {
            request_id: "r3".into(),
            approved: false,
            always: false
        })
    );
}

#[test]
fn a_paste_does_not_answer_a_prompt() {
    let mut app = app();
    app.prompt = Some(Prompt::approval("r1".into(), "bash".into()));
    app.on_paste("y");
    assert!(app.prompt.is_some(), "the pasted letter must not approve anything");
    assert!(app.input.text().is_empty(), "and it must not reach the draft");
    assert_eq!(
        app.on_key(key(KeyCode::Char('y'))),
        Some(Action::Approval {
            request_id: "r1".into(),
            approved: true,
            always: false
        }),
        "the prompt still answers its own key"
    );
}

/// "make it so" is a message, though it holds the `a` that allows for good.
#[test]
fn a_word_that_starts_with_no_answer_goes_to_the_draft() {
    let mut client = app();
    client.prompt = Some(Prompt::approval("r1".into(), "bash".into()));
    for letter in "make it so".chars() {
        assert_eq!(client.on_key(key(KeyCode::Char(letter))), None);
    }
    assert_eq!(client.input.text(), "make it so");
    assert!(client.prompt.is_some());

    // Non-alphabetic starters (`/agents`, `@app.rs`, `"always"`, `1a`) also start
    // typing without answering the approval, and slash popups stay hidden until
    // the prompt closes.
    for sample in ["/agents", "@app.rs", "\"always\"", "1a"] {
        let mut client = app();
        client.prompt = Some(Prompt::approval("r1".into(), "bash".into()));
        for ch in sample.chars() {
            assert_eq!(client.on_key(key(KeyCode::Char(ch))), None, "sample={sample}");
        }
        assert_eq!(client.input.text(), sample);
        assert!(client.prompt.is_some(), "prompt must wait for sample={sample}");
        assert!(!client.slash.is_open(), "slash popup must stay hidden under prompt");
    }

    // On an Ask prompt with options, `a`/`y`/`n` are not prompt answers so words
    // starting with them go intact to the draft, while option digits still answer.
    let ask_prompt = || {
        Prompt::ask(
            "ask1".into(),
            vec![horon_agent_tool_types::AskQuestion {
                id: Some("q1".into()),
                header: None,
                question: "Pick one".into(),
                options: vec![
                    horon_agent_tool_types::AskOption {
                        label: "one".into(),
                        description: None,
                    },
                    horon_agent_tool_types::AskOption {
                        label: "two".into(),
                        description: None,
                    },
                ],
                multi: false,
                recommended: None,
            }],
        )
    };
    for sample in ["actually use 2", "yes please", "no thanks"] {
        let mut client = app();
        client.prompt = Some(ask_prompt());
        for ch in sample.chars() {
            assert_eq!(client.on_key(key(KeyCode::Char(ch))), None, "ask sample={sample}");
        }
        assert_eq!(client.input.text(), sample);
        assert!(client.prompt.is_some());
    }
    let mut client = app();
    client.prompt = Some(ask_prompt());
    assert!(matches!(
        client.on_key(key(KeyCode::Char('2'))),
        Some(Action::Ask { .. })
    ));

    // In Vim Normal mode, plain command keys (`x`, `d`) must not bypass an open
    // approval and mutate the draft behind it.
    let mut client = app();
    client.vim.set_enabled(true);
    for ch in "keep".chars() {
        client.on_key(key(KeyCode::Char(ch)));
    }
    client.on_key(key(KeyCode::Esc));
    assert_eq!(client.vim.block_caret(), Some(true));
    client.prompt = Some(Prompt::approval("r1".into(), "bash".into()));
    assert_eq!(client.on_key(key(KeyCode::Char('x'))), None);
    assert_eq!(client.on_key(key(KeyCode::Char('d'))), None);
    assert_eq!(client.input.text(), "keep");
    assert!(client.prompt.is_some());
}

/// The same keys with the Korean input method on.
#[test]
fn shortcuts_go_by_the_key_and_not_by_its_korean_letter() {
    let mut app = app();
    app.prompt = Some(Prompt::approval("r1".into(), "bash".into()));
    assert!(matches!(
        app.on_key(key(KeyCode::Char('ㅛ'))),
        Some(Action::Approval {
            approved: true,
            always: false,
            ..
        })
    ));
    app.prompt = Some(Prompt::approval("r2".into(), "bash".into()));
    assert!(matches!(
        app.on_key(key(KeyCode::Char('ㅁ'))),
        Some(Action::Approval {
            approved: true,
            always: true,
            ..
        })
    ));
    app.prompt = Some(Prompt::approval("r3".into(), "bash".into()));
    assert!(matches!(
        app.on_key(key(KeyCode::Char('ㅜ'))),
        Some(Action::Approval {
            approved: false,
            always: false,
            ..
        })
    ));
    app.on_key(key(KeyCode::Char('ㅛ')));
    assert_eq!(app.input.text(), "ㅛ", "a letter is a letter in the draft");
    app.on_key(KeyEvent::new(KeyCode::Char('ㅕ'), KeyModifiers::CONTROL));
    assert_eq!(app.input.text(), "", "ctrl+u clears the line");
}

#[test]
fn one_key_needs_no_array_and_a_mistyped_action_names_the_one_that_was_meant() {
    let table = concat!(
        "app.submit = \"ctrl+y\"\n",
        "\"app.cancle\" = []\n",
        "\"promt.allow\" = []\n",
        "\"prompt.yes\" = []\n",
        "\"editor.paste\" = []\n",
        "\"app.quit\" = 3\n",
    )
    .parse()
    .unwrap();
    let (bindings, warnings) = crate::keys::Bindings::from_table(&table);
    let keys = bindings
        .keys_for("app.submit")
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert_eq!(keys, ["ctrl+y"]);
    assert!(
        warnings
            .iter()
            .any(|w| w == "unknown action `app.cancle`; ignored. Did you mean `app.cancel`?"),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w == "unknown action `promt.allow`; ignored. Did you mean `prompt.allow`?"),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w == "unknown action `prompt.yes`; ignored"),
        "shared prefix must not suggest an opposite action: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w == "unknown action `editor.paste`; ignored"),
        "shared prefix must not suggest an unrelated action: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("`app.quit` must be a key name or an array of them, not integer")),
        "{warnings:?}"
    );
}

#[test]
fn malformed_keybindings_warning_keeps_parse_error_joined_without_dangling_semicolon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("keybindings.toml");
    std::fs::write(&path, "[broken\n").expect("write malformed keybindings");

    let loader = super::Loader::at(path);
    let warning = loader
        .warnings()
        .iter()
        .find(|line| line.contains("cannot parse the file:"))
        .expect("parse warning expected");
    assert!(
        warning.ends_with("; keeping the last key bindings"),
        "unexpected warning suffix: {warning:?}"
    );
    assert!(
        !warning.contains("\n; keeping the last key bindings"),
        "warning broke onto a dangling semicolon line: {warning:?}"
    );
}
