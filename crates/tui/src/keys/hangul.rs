//! Shortcuts pressed while the Korean input method is on.
//!
//! The key marked `y` then sends `ㅛ`. A terminal that speaks the kitty keyboard
//! protocol can report `ctrl+c` as `ctrl+ㅊ` too. The letter says which key was
//! pressed, so a shortcut goes by the key.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The letters of the standard two-set layout, in the order of `KEYS`.
const LETTERS: &str = "ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡㅃㅉㄸㄲㅆㅒㅖ";
const KEYS: &str = "qwertyuiopasdfghjklzxcvbnmQWERTOP";

/// `event` with the Latin letter of its key, when it holds a Korean one.
pub(crate) fn latin(event: KeyEvent) -> KeyEvent {
    let KeyCode::Char(letter) = event.code else {
        return event;
    };
    let key = LETTERS.chars().zip(KEYS.chars()).find(|(korean, _)| *korean == letter);
    match key {
        Some((_, key)) => KeyEvent {
            code: KeyCode::Char(key),
            ..event
        },
        None => event,
    }
}

/// [`latin`] for a key pressed with a modifier, which never types a letter.
pub(crate) fn latin_chord(event: KeyEvent) -> KeyEvent {
    let types = event.modifiers.difference(KeyModifiers::SHIFT).is_empty();
    if types { event } else { latin(event) }
}
