//! Prompt-safe rendering of an inbound message and identity sanitization.

use crate::message::IrcMessage;

const MAX_HANDLE_CHARS: usize = 64;
const MAX_WORKSPACE_CHARS: usize = 160;

/// Strip control characters and Unicode bidi overrides, collapse whitespace,
/// and cap to `max_chars` scalar values for safe prompt/UI rendering.
pub fn sanitize_identity(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut count = 0usize;
    let mut prev_space = true;
    for ch in raw.chars() {
        if is_bidi_override(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                if count >= max_chars {
                    break;
                }
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_space = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_bidi_override(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Render one message as an `<irc>` element the model can read and reply to.
pub fn format_envelope(msg: &IrcMessage, from_handle: Option<&str>) -> String {
    let mut out = String::with_capacity(msg.body.len() + 128);
    out.push_str("<irc id=\"");
    write_attribute(&mut out, &msg.id.to_string());
    out.push_str("\" from=\"");
    write_attribute(&mut out, &msg.from);
    out.push('"');
    let raw_handle = from_handle.or(msg.from_handle.as_deref());
    if let Some(handle) = raw_handle {
        let clean = sanitize_identity(handle, MAX_HANDLE_CHARS);
        if !clean.is_empty() {
            out.push_str(" handle=\"");
            write_attribute(&mut out, &clean);
            out.push('"');
        }
    }
    if msg.external {
        out.push_str(" origin=\"external\"");
        if let Some(workspace) = msg.from_workspace.as_deref() {
            let clean = sanitize_identity(workspace, MAX_WORKSPACE_CHARS);
            if !clean.is_empty() {
                out.push_str(" workspace=\"");
                write_attribute(&mut out, &clean);
                out.push('"');
            }
        }
    }
    if let Some(reply_to) = msg.reply_to {
        out.push_str(" reply_to=\"");
        write_attribute(&mut out, &reply_to.to_string());
        out.push('"');
    }
    if msg.progress {
        out.push_str(" progress=\"true\"");
    }
    if msg.broadcast {
        out.push_str(" broadcast=\"true\"");
    }
    if msg.wake_relay {
        out.push_str(" wake_relay=\"true\"");
    }
    out.push('>');
    write_body(&mut out, &msg.body);
    out.push_str("</irc>");
    out
}

fn write_attribute(out: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            other => out.push(other),
        }
    }
}

/// Neutralize body tags that would forge prompt structure, leaving other text intact.
fn write_body(out: &mut String, body: &str) {
    const TAGS: [&str; 4] = ["<irc", "</irc", "<system-reminder", "</system-reminder"];
    let mut rest = body;
    while !rest.is_empty() {
        let next = TAGS
            .iter()
            .filter_map(|tag| rest.find(tag).map(|index| (index, *tag)))
            .min_by_key(|(index, _)| *index);
        let Some((index, tag)) = next else {
            out.push_str(rest);
            return;
        };
        out.push_str(&rest[..index]);
        out.push_str("&lt;");
        out.push_str(&tag[1..]);
        rest = &rest[index + tag.len()..];
    }
}
