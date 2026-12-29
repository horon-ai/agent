use std::sync::mpsc;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use crate::app::{Action, App, Opening};
use crate::sdk_bridge::{Connection, Incoming};
use crate::session_pins::PinStore;

struct Client {
    app: App,
    harness: mpsc::Sender<Incoming>,
}

fn connecting() -> Client {
    let (harness, events) = mpsc::channel();
    let mut app = App::new(String::new(), events);
    app.open_connecting(Opening {
        pick_session: false,
        pins: |_| PinStore::memory(),
        tab: None,
    });
    Client { app, harness }
}

impl Client {
    /// Hand one input to the client the way the frame loop does.
    fn act(&mut self, event: Event) -> Option<Action> {
        match self.app.admit(event)? {
            Event::Key(key) => self.app.on_key(key),
            Event::Paste(text) => {
                self.app.on_paste(&text);
                None
            }
            _ => None,
        }
    }

    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Option<Action> {
        self.act(Event::Key(KeyEvent::new(code, modifiers)))
    }

    fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            assert_eq!(self.press(KeyCode::Char(character), KeyModifiers::NONE), None);
        }
    }

    fn deliver(&mut self, incoming: Incoming) {
        self.harness.send(incoming).expect("the client is there");
        crate::loop_io::drain_events(&mut self.app);
    }

    /// Act on everything that waited.
    fn replay(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        while let Some(event) = self.app.next_held() {
            actions.extend(self.act(event));
        }
        actions
    }
}

fn connection() -> Incoming {
    Incoming::Connected(Box::new(Connection {
        session_id: "session_opening".to_string(),
        description: "socket · session_opening".to_string(),
        workspace: Some("/work".to_string()),
        local: false,
        scope: "socket".to_string(),
    }))
}

#[test]
fn typing_shows_before_the_connection_and_a_message_waits_for_it() {
    let mut client = connecting();
    client.type_text("first");
    assert_eq!(client.app.input.text(), "first");
    assert_eq!(client.press(KeyCode::Enter, KeyModifiers::NONE), None);
    client.type_text("second");
    client.act(Event::Paste(" pasted".to_string()));
    assert_eq!(
        client.app.input.text(),
        "first",
        "what follows a held key waits behind it"
    );
    assert!(client.replay().is_empty(), "nothing runs without a session");

    client.deliver(connection());
    assert_eq!(client.replay(), vec![Action::Send("first".to_string())]);
    assert_eq!(client.app.input.text(), "second pasted");
    assert_eq!(client.app.cwd.as_deref(), Some("/work"));
}

#[test]
fn leaving_does_not_wait_for_the_connection() {
    let mut client = connecting();
    client.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        client.press(KeyCode::Char('d'), KeyModifiers::CONTROL),
        Some(Action::Quit)
    );

    let mut korean = connecting();
    korean.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        korean.press(KeyCode::Char('ㅇ'), KeyModifiers::CONTROL),
        Some(Action::Quit),
        "ctrl+d reported as Korean ctrl+ㅇ also leaves while connecting"
    );

    let mut korean_cancel = connecting();
    korean_cancel.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        korean_cancel.press(KeyCode::Char('ㅊ'), KeyModifiers::CONTROL),
        Some(Action::Quit),
        "ctrl+c reported as Korean ctrl+ㅊ also leaves while connecting"
    );
}

#[test]
fn a_failed_connection_ends_the_client_with_its_reason() {
    let mut client = connecting();
    client.deliver(Incoming::ConnectFailed("no harness".to_string()));
    assert!(!client.app.running);
    assert_eq!(client.app.exit_code, 1);
    assert_eq!(client.app.take_connect_failure().as_deref(), Some("no harness"));
}

#[test]
fn a_session_whose_folder_is_gone_says_so_on_this_machine_only() {
    use crate::transcript::Item;
    let folder = tempfile::tempdir().unwrap();
    let gone = folder.path().join("renamed-{id}").display().to_string();
    let file_path = folder.path().join("not-a-dir");
    std::fs::write(&file_path, "file").unwrap();
    let regular_file = file_path.display().to_string();
    let here = folder.path().display().to_string();
    for (directory, local, warns) in [
        (&gone, true, true),
        (&gone, false, false),
        (&regular_file, true, true),
        (&here, true, false),
    ] {
        let mut app = App::new(String::new(), mpsc::channel().1);
        app.session_id = Some("session_moved".to_string());
        app.workspace_is_local = local;
        app.apply_session_directory(Some(directory));
        let said = app.transcript.items().iter().any(|item| {
            matches!(item, Item::Warning(text) if text.contains(directory) && text.contains("session move session_moved"))
        });
        assert_eq!(said, warns, "{directory} {local}");
    }
}
