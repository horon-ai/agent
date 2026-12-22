//! Key presses, written the way people write them: `Enter`, `Control+Shift+K`.

use anyhow::{Result, bail};
use serde_json::{Value, json};

/// The key's name for the page, its other names, and the number Windows gives it.
const NAMED: [(&str, &[&str], i64); 15] = [
    ("Enter", &["return"], 13),
    ("Tab", &[], 9),
    ("Escape", &["esc"], 27),
    ("Backspace", &[], 8),
    ("Delete", &["del"], 46),
    ("Insert", &[], 45),
    ("Home", &[], 36),
    ("End", &[], 35),
    ("PageUp", &[], 33),
    ("PageDown", &[], 34),
    ("ArrowLeft", &["left"], 37),
    ("ArrowUp", &["up"], 38),
    ("ArrowRight", &["right"], 39),
    ("ArrowDown", &["down"], 40),
    (" ", &["space"], 32),
];

const ALT: u8 = 1;
const CONTROL: u8 = 2;
const META: u8 = 4;
const SHIFT: u8 = 8;

/// The two events of one press: the key going down, and up again.
pub(crate) fn press(wanted: &str) -> Result<[Value; 2]> {
    let mut modifiers = 0;
    let mut rest = wanted;
    // What follows the last `+` is the key, which can be `+` itself.
    while let Some((modifier, key)) = rest
        .split_once('+')
        .filter(|(first, key)| !first.is_empty() && !key.is_empty())
    {
        modifiers |= match modifier.trim().to_ascii_lowercase().as_str() {
            "alt" | "option" => ALT,
            "control" | "ctrl" => CONTROL,
            "meta" | "cmd" | "command" => META,
            "shift" => SHIFT,
            other => bail!("{other:?} is not one of Control, Shift, Alt and Meta"),
        };
        rest = key;
    }
    let (key, code, number) = named(rest)?;
    let typed = match key.as_str() {
        "Enter" => Some("\r".to_string()),
        key if key.chars().count() == 1 => Some(key.to_string()),
        _ => None,
    };
    // With one of these held the key is a command and writes nothing.
    let typed = typed.filter(|_| modifiers & (ALT | CONTROL | META) == 0);
    let typed = typed.map(|text| {
        if modifiers & SHIFT == 0 {
            text
        } else {
            text.to_uppercase()
        }
    });
    let event = json!({"key": typed.as_ref().filter(|text| *text != "\r").unwrap_or(&key), "code": code,
        "windowsVirtualKeyCode": number, "nativeVirtualKeyCode": number, "modifiers": modifiers});
    let (mut down, mut up) = (event.clone(), event);
    down["type"] = json!(if typed.is_some() { "keyDown" } else { "rawKeyDown" });
    if let Some(text) = typed {
        down["text"] = json!(text);
    }
    up["type"] = json!("keyUp");
    Ok([down, up])
}

fn named(wanted: &str) -> Result<(String, String, i64)> {
    let lower = wanted.to_ascii_lowercase();
    let known = NAMED.iter().find(|(name, others, _)| {
        wanted == *name || lower == name.to_ascii_lowercase() || others.contains(&lower.as_str())
    });
    if let Some((name, _, number)) = known {
        let code = if *name == " " { "Space" } else { name };
        return Ok(((*name).to_string(), code.to_string(), *number));
    }
    if let Some(Ok(number @ 1..=12)) = lower.strip_prefix('f').map(str::parse::<i64>) {
        return Ok((format!("F{number}"), format!("F{number}"), 111 + number));
    }
    let mut letters = wanted.chars();
    match (letters.next(), letters.next()) {
        (Some(letter), None) => {
            let upper = letter.to_ascii_uppercase();
            let (code, number) = match letter {
                'a'..='z' | 'A'..='Z' => (format!("Key{upper}"), i64::from(u32::from(upper))),
                '0'..='9' => (format!("Digit{letter}"), i64::from(u32::from(letter))),
                _ => (String::new(), 0),
            };
            Ok((letter.to_string(), code, number))
        }
        _ => bail!(
            "{wanted:?} is not a key; name one such as Enter, Escape, ArrowDown, F5 or a, with Control+, Shift+, Alt+ or Meta+ before it"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_is_what_the_keyboard_would_send() {
        let shown = |wanted: &str| {
            let [down, up] = press(wanted).expect("a key");
            assert_eq!((&up["type"], &up["key"]), (&json!("keyUp"), &down["key"]));
            json!([
                down["type"],
                down["key"],
                down["code"],
                down["windowsVirtualKeyCode"],
                down["modifiers"],
                down["text"]
            ])
        };
        assert_eq!(shown("Enter"), json!(["keyDown", "Enter", "Enter", 13, 0, "\r"]));
        assert_eq!(shown("esc"), json!(["rawKeyDown", "Escape", "Escape", 27, 0, null]));
        assert_eq!(shown("a"), json!(["keyDown", "a", "KeyA", 65, 0, "a"]));
        assert_eq!(shown("Shift+a"), json!(["keyDown", "A", "KeyA", 65, 8, "A"]));
        assert_eq!(shown("Ctrl+Shift+k"), json!(["rawKeyDown", "k", "KeyK", 75, 10, null]));
        assert_eq!(shown("Space"), json!(["keyDown", " ", "Space", 32, 0, " "]));
        assert_eq!(shown("F5"), json!(["rawKeyDown", "F5", "F5", 116, 0, null]));
        assert_eq!(shown("Control++"), json!(["rawKeyDown", "+", "", 0, 2, null]));
        for wrong in ["", "Hyper+a", "Entr", "F13"] {
            assert!(press(wrong).is_err(), "{wrong:?}");
        }
    }
}
