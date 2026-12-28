//! Reading a command file, and the substitution applied when it runs.
//!
//! The block between two `---` lines is not YAML. Only `key: value` lines are
//! read, which covers `description` and `argument-hint` without adding a
//! parser dependency for a two-key block. An unreadable line is skipped rather
//! than failing the file: a command that still has its body is more useful than
//! no command at all.
//!
//! Substitution is one pass over the body. `$ARGUMENTS` is the whole argument
//! string and `$1`…`$9` are the whitespace-split words; a placeholder with no
//! value becomes empty. Argument text is never scanned again, so an argument
//! that contains a dollar sign cannot inject a placeholder.

use horon_agent_sdk::RuntimeCommand;

/// The words after a harness command.
///
/// `/loop` and `/overnight` end in a text for the model, which the harness puts
/// together again with single spaces. Line breaks and wider gaps stay in front
/// of the word they precede, so that a list or code in it keeps its lines.
pub(super) fn server_arguments(command: RuntimeCommand, text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut rest = text.trim();
    let has_text = matches!(command, RuntimeCommand::Loop | RuntimeCommand::Overnight);
    while !rest.is_empty() {
        let start = rest.len() - rest.trim_start().len();
        let end = rest[start..]
            .find(char::is_whitespace)
            .map_or(rest.len(), |at| start + at);
        // The harness adds one space itself.
        let gap = if has_text {
            usize::from(rest.starts_with(' '))
        } else {
            start
        };
        words.push(rest[gap..end].to_string());
        rest = &rest[end..];
    }
    words
}

/// A command file after its frontmatter has been separated from its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    /// The frontmatter `description`, when the file has one.
    pub description: Option<String>,
    /// The frontmatter `argument-hint`, when the file has one.
    pub argument_hint: Option<String>,
    /// The text sent as a message, before substitution.
    pub body: String,
}

/// Split a command file into frontmatter and body.
///
/// A file that does not start with a `---` line has no frontmatter. A block
/// that never closes is not frontmatter either: the whole file is the body,
/// because a missing delimiter must not silently delete text.
pub fn parse(text: &str) -> ParsedCommand {
    // Some editors on Windows put a byte order mark in front of a file.
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return ParsedCommand {
            description: None,
            argument_hint: None,
            body: text.trim_end().to_string(),
        };
    }
    let mut description = None;
    let mut argument_hint = None;
    let mut closed = false;
    for line in lines.by_ref() {
        let line = line.trim();
        if line == "---" {
            closed = true;
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = sanitize_single_line(&unquote(value.trim()));
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "description" => description = Some(value),
            "argument-hint" => argument_hint = Some(value),
            _ => {}
        }
    }
    if !closed {
        return ParsedCommand {
            description: None,
            argument_hint: None,
            body: text.trim_end().to_string(),
        };
    }
    let body = lines.collect::<Vec<&str>>().join("\n");
    ParsedCommand {
        description,
        argument_hint,
        body: body.trim_end().to_string(),
    }
}

/// The first non-empty body line, trimmed to 60 characters.
///
/// A file without a frontmatter description still needs one line in `/help`,
/// and its body's first line is the closest thing to a summary it has.
pub fn fallback_description(body: &str) -> String {
    let line = match body.lines().map(sanitize_single_line).find(|line| !line.is_empty()) {
        Some(line) => line,
        None => return String::new(),
    };
    let mut text: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        text.push_str("...");
    }
    text
}

/// Strip ANSI escape sequences and collapse control characters into single
/// spaces for command descriptions and argument hints shown in `/help` and
/// completion menus.
fn sanitize_single_line(raw: &str) -> String {
    let stripped = crate::look::strip_ansi_escapes(raw);
    let mut out = String::with_capacity(stripped.len());
    let mut pending_space = false;
    for ch in stripped.chars() {
        if ch.is_control() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if !ch.is_whitespace() && !out.ends_with(char::is_whitespace) {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

/// Replace `$ARGUMENTS` and `$1`…`$9` in one pass.
pub fn substitute(body: &str, arguments: &str) -> String {
    let arguments = arguments.trim();
    let words: Vec<&str> = arguments.split_whitespace().collect();
    let mut text = String::with_capacity(body.len() + arguments.len());
    let mut rest = body;
    while let Some(index) = rest.find('$') {
        text.push_str(&rest[..index]);
        let tail = &rest[index + 1..];
        if let Some(after) = tail.strip_prefix("ARGUMENTS") {
            text.push_str(arguments);
            rest = after;
            continue;
        }
        let mut characters = tail.chars();
        match characters.next() {
            // A second digit means the line names position 10 or more, which a
            // command file has no way to receive; leave it as written.
            Some(digit @ '1'..='9') if !matches!(characters.clone().next(), Some('0'..='9')) => {
                let position = usize::from(digit as u8 - b'0');
                if let Some(word) = words.get(position - 1) {
                    text.push_str(word);
                }
                rest = characters.as_str();
            }
            _ => {
                text.push('$');
                rest = tail;
            }
        }
    }
    text.push_str(rest);
    text
}

/// Strip one matching pair of quotes around a frontmatter value.
fn unquote(value: &str) -> String {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}
