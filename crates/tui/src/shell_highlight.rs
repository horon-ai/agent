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

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::theme::Theme;

/// Characters an operator is made of.
const OPERATOR: &[char] = &['|', '&', ';', '<', '>'];

/// The spans `line` is drawn with. `command` says whether the line starts in
/// command position: a line that continues the one before it with a trailing
/// `\` does not. The answer says whether the next line does.
pub(crate) fn line(line: &str, command: bool, theme: &Theme) -> (Vec<Span<'static>>, bool) {
    let program = Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD);
    let option = Style::default().fg(theme.core.warning);
    let string = Style::default().fg(theme.core.success);
    let quiet = Style::default().fg(theme.core.muted);
    let plain = Style::default().fg(theme.core.text);

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut at_command = command;
    let chars: Vec<char> = line.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let start = index;
        let character = chars[index];
        if character.is_whitespace() {
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
            spans.push(Span::raw(collect(&chars[start..index])));
            continue;
        }
        if character == '#' {
            spans.push(Span::styled(collect(&chars[start..]), quiet));
            break;
        }
        if OPERATOR.contains(&character) {
            while index < chars.len() && OPERATOR.contains(&chars[index]) {
                index += 1;
            }
            let operator = collect(&chars[start..index]);
            // A pipe, a list separator or a background `&` starts a new
            // command; a redirection such as `2>&1` does not.
            at_command = !operator.contains(['<', '>']);
            spans.push(Span::styled(operator, quiet));
            continue;
        }
        // One word: quoted parts stay inside it, and an operator or a space
        // ends it.
        let mut quoted = false;
        while index < chars.len() && !chars[index].is_whitespace() && !OPERATOR.contains(&chars[index]) {
            if let quote @ ('\'' | '"') = chars[index] {
                quoted = true;
                index += 1;
                while index < chars.len() && chars[index] != quote {
                    index += usize::from(quote == '"' && chars[index] == '\\') + 1;
                }
                index = (index + 1).min(chars.len());
            } else {
                index += 1;
            }
        }
        let word = collect(&chars[start..index]);
        let assignment = at_command && is_assignment(&word);
        let style = if assignment {
            quiet
        } else if at_command {
            program
        } else if quoted && (word.starts_with('\'') || word.starts_with('"')) {
            string
        } else if word.starts_with('-') || word.chars().all(|digit| digit.is_ascii_digit()) {
            option
        } else {
            plain
        };
        if !assignment {
            at_command = false;
        }
        spans.push(Span::styled(word, style));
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
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '_')
        }
        None => false,
    }
}

fn collect(chars: &[char]) -> String {
    chars.iter().collect()
}

#[cfg(test)]
#[path = "shell_highlight_tests.rs"]
mod tests;
