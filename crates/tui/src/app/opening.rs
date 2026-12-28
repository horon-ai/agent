//! The screen before the first connection stands.
//!
//! The client draws and reads keys at once, while its bridge thread still
//! starts or reaches the harness. Typing goes into the draft as always. Any
//! other key may ask the harness for something, so it waits, together with
//! everything typed after it, and runs in order once the session is there.

use std::collections::VecDeque;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use super::App;
use crate::herdr_plugin::Plugin;
use crate::keys::{self, Key};
use crate::sdk_bridge::{Command, Connection};
use crate::session_pins::PinStore;
use crate::wake::Waking;

/// What the status line says until the session answers.
const CONNECTING: &str = "connecting";

/// What a client does as soon as its first connection stands.
pub(crate) struct Opening {
    /// Open the list `/resume` shows.
    pub(crate) pick_session: bool,
    /// The store of the pins kept for the endpoint named.
    pub(crate) pins: fn(String) -> PinStore,
    /// Let the terminal tab follow the session, when it is a local one, and
    /// send what the tab asks for here.
    pub(crate) tab: Option<Waking<Command>>,
}

/// The first connection as the app sees it. An app that never opened one, such
/// as a test's, waits for nothing.
#[derive(Default)]
pub(super) struct FirstConnection {
    /// Set while the connection is still being made.
    opening: Option<Opening>,
    held: VecDeque<Event>,
    failure: Option<String>,
}

impl App {
    /// Start as a client whose connection is still being made.
    pub(crate) fn open_connecting(&mut self, opening: Opening) {
        self.session_status = Some(CONNECTING.to_string());
        self.first_connection.opening = Some(opening);
    }

    /// Give `event` back to be acted on now, or keep it for the connection.
    ///
    /// Leaving works at any time, whatever waits before it.
    pub(crate) fn admit(&mut self, event: Event) -> Option<Event> {
        if self.first_connection.opening.is_none() {
            return Some(event);
        }
        let first = self.first_connection.held.is_empty();
        let now = match &event {
            Event::Key(key) => (first && edits_draft(key)) || self.leaves(key),
            Event::Paste(_) => first,
            _ => true,
        };
        if now {
            return Some(event);
        }
        self.first_connection.held.push_back(event);
        None
    }

    /// The next input that waited for the connection.
    pub(crate) fn next_held(&mut self) -> Option<Event> {
        if self.first_connection.opening.is_some() {
            return None;
        }
        self.first_connection.held.pop_front()
    }

    fn leaves(&self, key: &KeyEvent) -> bool {
        let bound = Key::from_event(keys::hangul::latin_chord(*key))
            .and_then(|pressed| self.bindings.resolve_editing(&pressed));
        matches!(bound, Some(keys::ids::APP_QUIT | keys::ids::APP_CANCEL))
    }

    /// The bridge reached the harness and has a session.
    pub(crate) fn connected(&mut self, connection: Connection) {
        let Some(opening) = self.first_connection.opening.take() else {
            return;
        };
        self.session_status = None;
        self.description = connection.description;
        self.workspace_is_local = connection.local;
        // The session's own directory names the workspace: `--cwd` is what the
        // create was asked for, and a resumed session reports the directory it
        // already has. One that names none keeps the launch directory on
        // screen, but path completion stays off, because where the session
        // works is then only a guess.
        self.apply_session_directory(connection.workspace.as_deref());
        // The endpoint names the list of pins this client reads and writes: two
        // daemons can issue the same session id, so the file keeps them apart.
        self.pins.store = (opening.pins)(connection.scope);
        self.load_pins();
        if let Some(commands) = opening.tab.filter(|_| connection.local) {
            self.herdr = Plugin::start(commands, &connection.session_id, self.cwd.as_deref());
        }
        // The session the connect created stays unstored until it holds a
        // message, so picking another one leaves nothing behind.
        if opening.pick_session {
            let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleResume);
            if let Some(action) = self.change_session("resume", title, "") {
                self.outbox.push_back(action);
            }
        }
    }

    /// There is no harness to talk to, so the client ends and says why.
    pub(crate) fn connect_failed(&mut self, message: String) {
        self.first_connection.failure = Some(message);
        self.running = false;
        self.exit_code = 1;
    }

    /// Why the first connection failed, for the shell's own screen.
    pub(crate) fn take_connect_failure(&mut self) -> Option<String> {
        self.first_connection.failure.take()
    }
}

/// Whether a key only changes the draft.
pub(super) fn edits_draft(key: &KeyEvent) -> bool {
    key.modifiers.difference(KeyModifiers::SHIFT).is_empty()
        && matches!(
            key.code,
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete | KeyCode::Left | KeyCode::Right
        )
}

#[cfg(test)]
#[path = "opening_tests.rs"]
mod tests;
