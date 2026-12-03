//! Colours for a shell command drawn on a tool card.
//!
//! This is a reading aid, not a parser: one line is split into words, quoted
//! strings, operators and comments the way a POSIX shell would split them, and
//! each kind gets its own colour. The word in command position (the start of
//! the line, or the word after `|`, `||`, `&&`, `;` or `&`, past any
//! `NAME=value` assignments) is the program and is drawn bold in the accent
//! colour; an option (`-x`, `--name`) and a bare number are drawn in the warning
//! colour, a quoted string in the success colour, and operators and comments
//! are muted. Nothing is expanded or run, and a string left open at the end of
//! the line is drawn as a string to the end.

use std::borrow::Cow;

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::theme::Theme;

/// Whether a character belongs to a shell operator token.
fn is_operator(character: char) -> bool {
    matches!(character, '|' | '&' | ';' | '<' | '>')
}

/// Borrow common shell operators without allocating.
fn static_operator(operator: &str) -> Cow<'static, str> {
    match operator {
        "|" => Cow::Borrowed("|"),
        "||" => Cow::Borrowed("||"),
        "&&" => Cow::Borrowed("&&"),
        ";" => Cow::Borrowed(";"),
        "&" => Cow::Borrowed("&"),
        ">" => Cow::Borrowed(">"),
        ">>" => Cow::Borrowed(">>"),
        "<" => Cow::Borrowed("<"),
        ">&" => Cow::Borrowed(">&"),
        other => Cow::Owned(other.to_owned()),
    }
}

/// The spans `line` is drawn with. `command` says whether the line starts in
/// command position: a line that continues the one before it with a trailing
/// `\` does not. The answer says whether the next line does.
pub(crate) fn line(line: &str, command: bool, theme: &Theme) -> (Vec<Span<'static>>, bool) {
    let program = Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD);
    let option = Style::default().fg(theme.core.warning);
    let string = Style::default().fg(theme.core.success);
    let quiet = Style::default().fg(theme.core.muted);
    let plain = Style::default().fg(theme.core.text);

    let mut spans: Vec<Span<'static>> = Vec::with_capacity(8);
    let mut at_command = command;
    let mut iter = line.char_indices().peekable();
    while let Some((start, character)) = iter.next() {
        if character.is_whitespace() {
            let mut end = start + character.len_utf8();
            while let Some(&(pos, next_ch)) = iter.peek() {
                if !next_ch.is_whitespace() {
                    break;
                }
                end = pos + next_ch.len_utf8();
                iter.next();
            }
            let slice = &line[start..end];
            spans.push(if slice == " " {
                Span::raw(" ")
            } else {
                Span::raw(slice.to_owned())
            });
            continue;
        }
        if character == '#' {
            spans.push(Span::styled(line[start..].to_owned(), quiet));
            break;
        }
        if is_operator(character) {
            let mut end = start + character.len_utf8();
            while let Some(&(pos, next_ch)) = iter.peek() {
                if !is_operator(next_ch) {
                    break;
                }
                end = pos + next_ch.len_utf8();
                iter.next();
            }
            let operator = &line[start..end];
            // A pipe, a list separator or a background `&` starts a new
            // command; a redirection such as `2>&1` does not.
            at_command = !operator.contains(['<', '>']);
            spans.push(Span::styled(static_operator(operator), quiet));
            continue;
        }
        // One word: quoted parts stay inside it, and an operator or a space
        // ends it.
        let mut quoted = false;
        let mut end = start + character.len_utf8();
        let mut cur = character;
        loop {
            if let quote @ ('\'' | '"') = cur {
                quoted = true;
                while let Some((pos, qch)) = iter.next() {
                    end = pos + qch.len_utf8();
                    if qch == quote {
                        break;
                    }
                    if quote == '"'
                        && qch == '\\'
                        && let Some((esc_pos, esc_ch)) = iter.next()
                    {
                        end = esc_pos + esc_ch.len_utf8();
                    }
                }
            }
            match iter.peek().copied() {
                Some((pos, next_ch)) if !next_ch.is_whitespace() && !is_operator(next_ch) => {
                    iter.next();
                    end = pos + next_ch.len_utf8();
                    cur = next_ch;
                }
                _ => break,
            }
        }
        let word = &line[start..end];
        let assignment = at_command && is_assignment(word);
        let style = if assignment {
            quiet
        } else if at_command {
            program
        } else if quoted && (word.starts_with('\'') || word.starts_with('"')) {
            string
        } else if word.starts_with('-') || word.bytes().all(|digit| digit.is_ascii_digit()) {
            option
        } else {
            plain
        };
        if !assignment {
            at_command = false;
        }
        spans.push(Span::styled(word.to_owned(), style));
    }
    let continues = line.trim_end().ends_with('\\');
    let next = if continues { at_command } else { true };
    (spans, next)
}

/// Whether a word in command position sets a variable for the command after it.
fn is_assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && !name.starts_with(|first: char| first.is_ascii_digit())
                && name
                    .bytes()
                    .all(|character| character.is_ascii_alphanumeric() || character == b'_')
        }
        None => false,
    }
}

#[cfg(test)]
#[path = "shell_highlight_tests.rs"]
mod tests;
