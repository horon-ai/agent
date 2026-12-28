use std::borrow::Cow;
use std::io::IsTerminal;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_properties::emoji::{
    EmojiStatus, UnicodeEmoji, is_emoji_presentation_selector, is_regional_indicator, is_text_presentation_selector,
    is_zwj,
};
use unicode_segmentation::UnicodeSegmentation;

static EMOJI_ENABLED: AtomicBool = AtomicBool::new(true);

#[macro_export]
macro_rules! terminal_print {
    ($($arg:tt)*) => {{
        let message = ::std::format!($($arg)*);
        ::std::print!("{}", $crate::output_style::stdout_text(&message));
    }};
}

#[macro_export]
macro_rules! terminal_println {
    () => { ::std::println!() };
    ($($arg:tt)*) => {{
        let message = ::std::format!($($arg)*);
        ::std::println!("{}", $crate::output_style::stdout_text(&message));
    }};
}

#[macro_export]
macro_rules! terminal_eprint {
    ($($arg:tt)*) => {{
        let message = ::std::format!($($arg)*);
        ::std::eprint!("{}", $crate::output_style::stderr_text(&message));
    }};
}

#[macro_export]
macro_rules! terminal_eprintln {
    () => { ::std::eprintln!() };
    ($($arg:tt)*) => {{
        let message = ::std::format!($($arg)*);
        ::std::eprintln!("{}", $crate::output_style::stderr_text(&message));
    }};
}

/// Set whether terminal-facing output may contain emoji.
pub fn set_emoji_enabled(enabled: bool) {
    EMOJI_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Return whether terminal-facing output may contain emoji.
pub fn emoji_enabled() -> bool {
    EMOJI_ENABLED.load(Ordering::Relaxed)
}

/// Text of a model, a tool or a file as it is printed on standard output.
pub fn stdout_text(text: &str) -> Cow<'_, str> {
    static TERMINAL: LazyLock<bool> = LazyLock::new(|| std::io::stdout().is_terminal());
    for_stream(text, *TERMINAL)
}

/// Like [`stdout_text`], for standard error.
pub fn stderr_text(text: &str) -> Cow<'_, str> {
    static TERMINAL: LazyLock<bool> = LazyLock::new(|| std::io::stderr().is_terminal());
    for_stream(text, *TERMINAL)
}

/// A terminal obeys what it is sent, so it gets the text without control
/// sequences. A file or a pipe gets every byte.
fn for_stream(text: &str, terminal: bool) -> Cow<'_, str> {
    if !terminal || !text.contains(is_unsafe_control) {
        return terminal_text(text);
    }
    Cow::Owned(terminal_text(&without_controls(text)).into_owned())
}

fn is_unsafe_control(ch: char) -> bool {
    ch.is_control() && !matches!(ch, '\n' | '\t')
}

/// Drop control characters, and with an escape character the sequence it starts.
/// A sequence that is cut off ends with its line or with the text.
fn without_controls(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        // The 8-bit form of a sequence is one character.
        let kind = match ch {
            '\u{1b}' => chars.next_if(|next| matches!(next, ' '..='~')),
            '\u{9b}' => Some('['),
            '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => Some(']'),
            _ if is_unsafe_control(ch) => None,
            _ => {
                output.push(ch);
                None
            }
        };
        match kind {
            Some('[') => {
                while let Some(next) = chars.next_if(|next| matches!(next, ' '..='~')) {
                    if matches!(next, '@'..='~') {
                        break;
                    }
                }
            }
            Some(']' | 'P' | 'X' | '^' | '_') => {
                while let Some(next) = chars.next_if(|next| *next != '\n') {
                    let closed = next == '\u{1b}' && chars.next_if_eq(&'\\').is_some();
                    if closed || matches!(next, '\u{7}' | '\u{9c}') {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    output
}

/// Adapt terminal-facing text to the configured emoji preference.
pub fn terminal_text(text: &str) -> Cow<'_, str> {
    terminal_text_with_emoji(text, emoji_enabled())
}

/// Adapt terminal-facing text using an explicit emoji preference.
pub fn terminal_text_with_emoji(text: &str, enabled: bool) -> Cow<'_, str> {
    if enabled || text.is_ascii() || !contains_emoji(text) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(replace_emoji_with_ascii(text))
    }
}

/// Replace emoji grapheme clusters with compact ASCII markers.
pub fn replace_emoji_with_ascii(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for grapheme in text.graphemes(true) {
        if grapheme_is_emoji(grapheme) {
            output.push_str(emoji_ascii_fallback(grapheme));
        } else {
            output.push_str(grapheme);
        }
    }
    output
}

fn contains_emoji(text: &str) -> bool {
    text.graphemes(true).any(grapheme_is_emoji)
}

fn emoji_ascii_fallback(grapheme: &str) -> &'static str {
    if grapheme.chars().any(|ch| matches!(ch, '✓' | '✔' | '✅')) {
        "+"
    } else if grapheme.chars().any(|ch| matches!(ch, '✕' | '✗' | '❌' | '❎')) {
        "x"
    } else if grapheme.chars().any(|ch| matches!(ch, '⚠' | '🚨')) {
        "!"
    } else if grapheme.chars().any(|ch| matches!(ch, '➡' | '👉' | '➜' | '➤')) {
        "->"
    } else if grapheme.chars().any(|ch| matches!(ch, '⬅' | '👈')) {
        "<-"
    } else {
        "*"
    }
}

fn grapheme_is_emoji(grapheme: &str) -> bool {
    let has_text_selector = grapheme.chars().any(is_text_presentation_selector);
    let has_emoji_selector = grapheme.chars().any(is_emoji_presentation_selector);
    if has_text_selector && !has_emoji_selector {
        return false;
    }

    let has_emoji_char = grapheme.chars().any(UnicodeEmoji::is_emoji_char);
    let regional_indicators = grapheme.chars().filter(|ch| is_regional_indicator(*ch)).count();
    has_emoji_selector
        || grapheme.contains('\u{20E3}')
        || regional_indicators >= 2
        || (has_emoji_char && grapheme.chars().any(is_zwj))
        || grapheme.chars().any(|ch| {
            matches!(
                ch.emoji_status(),
                EmojiStatus::EmojiPresentation
                    | EmojiStatus::EmojiPresentationAndModifierBase
                    | EmojiStatus::EmojiPresentationAndEmojiComponent
                    | EmojiStatus::EmojiPresentationAndModifierAndEmojiComponent
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_gets_no_sequences_and_a_pipe_gets_every_byte() {
        for (raw, shown) in [
            ("한글 🙂\tline\n", "한글 🙂\tline\n"),
            ("\u{1b}[31mred\u{1b}[0m\r\nnext", "red\nnext"),
            ("a\u{1b}]0;title\u{7}b\u{1b}]52;c;aGk=\u{1b}\\c", "abc"),
            ("a\u{9b}2Jb\u{9d}0;t\u{9c}c\u{8}\u{7f}", "abc"),
            // Cut off, as at the end of a piece of a streamed answer.
            ("a\u{1b}[3", "a"),
            ("a\u{1b}]0;title\nb", "a\nb"),
            ("a\u{1b}", "a"),
        ] {
            assert_eq!(for_stream(raw, true), shown, "{raw:?}");
            assert_eq!(for_stream(raw, false), raw);
        }
    }
}
