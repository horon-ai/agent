//! Markdown transcript export.
//!
//! One renderer serves the harness API request, the CLI `export` command and
//! the ambient runner, so the three can never disagree about the text a user
//! sees. Two transformations are applied while rendering rather than before:
//!
//! - Secrets are redacted through [`crate::message::redact_secrets`], the same
//!   pattern table the disk path uses.
//! - A tool result longer than [`MAX_TOOL_RESULT_BYTES`] is cut at a UTF-8
//!   boundary and replaced with a marker naming the original size, so one
//!   runaway command cannot make a transcript unreadable.
//!
//! Both transformations happen once, in [`stream_export`], so the HTML report
//! ([`crate::session_export_html`]) shows exactly the text the Markdown export
//! does, escaped for its own format instead of turned into Markdown.

use std::borrow::Cow;
use std::io::Write as _;

use crate::message::{ContentBlock, Role};
use crate::session::{Session, StoredMessage};
use anyhow::Result;

/// Longest tool result kept verbatim in an exported transcript.
pub const MAX_TOOL_RESULT_BYTES: usize = 4096;

/// Streaming target shared by the Markdown and HTML transcript exporters.
///
/// Redaction and truncation happen once in [`stream_export`], so both formats
/// always emit identical text without allocating intermediate projected trees.
pub(crate) trait ExportSink {
    fn begin_message(&mut self, role: &'static str);
    fn end_message(&mut self);
    fn text(&mut self, text: &str);
    fn thinking(&mut self, text: &str);
    fn tool_call(&mut self, name: &str, input: &serde_json::Value);
    fn tool_result(&mut self, label: &'static str, content: &str, truncated_total: Option<usize>);
    fn placeholder(&mut self, label: &'static str);
}

/// Serialize a JSON value while redacting every string leaf in place.
struct RedactedJson<'a>(&'a serde_json::Value);

impl serde::Serialize for RedactedJson<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self.0 {
            serde_json::Value::Null => serializer.serialize_unit(),
            serde_json::Value::Bool(value) => serializer.serialize_bool(*value),
            serde_json::Value::Number(value) => value.serialize(serializer),
            serde_json::Value::String(text) => {
                let clean = strip_export_ansi(text);
                serializer.serialize_str(&crate::message::redact_secrets(&clean))
            }
            serde_json::Value::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&RedactedJson(item))?;
                }
                seq.end()
            }
            serde_json::Value::Object(fields) => {
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for (key, value) in fields {
                    let clean_key = strip_export_ansi(key);
                    map.serialize_entry(&crate::message::redact_secrets(&clean_key), &RedactedJson(value))?;
                }
                map.end()
            }
        }
    }
}

pub(crate) fn write_redacted_pretty_json<W: std::io::Write>(writer: &mut W, value: &serde_json::Value) {
    if serde_json::to_writer_pretty(&mut *writer, &RedactedJson(value)).is_err() {
        let _fallback = serde_json::to_writer(&mut *writer, &RedactedJson(value));
    }
}

struct MarkdownSink(Vec<u8>);

impl ExportSink for MarkdownSink {
    fn begin_message(&mut self, role: &'static str) {
        self.0.extend_from_slice(b"### ");
        self.0.extend_from_slice(role.as_bytes());
        self.0.extend_from_slice(b"\n\n");
    }

    fn end_message(&mut self) {}

    fn text(&mut self, text: &str) {
        self.0.extend_from_slice(text.as_bytes());
        self.0.extend_from_slice(b"\n\n");
    }

    fn thinking(&mut self, text: &str) {
        self.0.extend_from_slice(b"*Thinking:* ");
        self.0.extend_from_slice(text.as_bytes());
        self.0.extend_from_slice(b"\n\n");
    }

    fn tool_call(&mut self, name: &str, input: &serde_json::Value) {
        self.0.extend_from_slice(b"**Tool: `");
        self.0.extend_from_slice(name.as_bytes());
        self.0.extend_from_slice(b"`**\n```json\n");
        write_redacted_pretty_json(&mut self.0, input);
        self.0.extend_from_slice(b"\n```\n\n");
    }

    fn tool_result(&mut self, label: &'static str, content: &str, truncated_total: Option<usize>) {
        let fence_len = markdown_fence_len(content);
        self.0.extend_from_slice(b"**");
        self.0.extend_from_slice(label.as_bytes());
        self.0.extend_from_slice(b":**\n");
        self.0.resize(self.0.len() + fence_len, b'`');
        self.0.push(b'\n');
        self.0.extend_from_slice(content.as_bytes());
        if let Some(total) = truncated_total {
            let _write_res = write!(self.0, "\n… (truncated, {total} bytes total)");
        }
        self.0.push(b'\n');
        self.0.resize(self.0.len() + fence_len, b'`');
        self.0.extend_from_slice(b"\n\n");
    }

    fn placeholder(&mut self, label: &'static str) {
        self.0.push(b'[');
        self.0.extend_from_slice(label.as_bytes());
        self.0.extend_from_slice(b"]\n\n");
    }
}

/// Render visible history as a Markdown transcript.
///
/// Each message becomes a `### User`, `### Assistant` or `### Tool` heading
/// followed by its content blocks. Text is redacted, a tool call is shown as a fenced JSON
/// block, and a tool result is shown as a fenced block truncated at
/// [`MAX_TOOL_RESULT_BYTES`].
pub fn render_markdown(messages: &[StoredMessage]) -> String {
    let mut sink = MarkdownSink(Vec::with_capacity(messages.len().saturating_mul(256)));
    stream_export(messages, &mut sink);
    String::from_utf8(sink.0).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

/// Render a session's full history as a Markdown transcript.
pub fn export_session_markdown(session: &Session) -> Result<String> {
    Ok(render_markdown(&session.history_messages()?))
}

/// Strip leading and trailing harness-injected `<system-reminder>...</system-reminder>`
/// blocks from user-role text, returning `None` when nothing user-authored remains.
fn visible_user_text(text: &str) -> Option<&str> {
    if !text.contains("<system-reminder>") {
        return Some(text);
    }
    let mut rest = text.trim();
    while let Some(after_open) = rest.strip_prefix("<system-reminder>") {
        let end = after_open.find("</system-reminder>")?;
        rest = after_open[end + "</system-reminder>".len()..].trim_start();
    }
    while let Some(before_close) = rest.strip_suffix("</system-reminder>") {
        let Some(open) = before_close.rfind("<system-reminder>") else {
            break;
        };
        if before_close[open + "<system-reminder>".len()..].contains("</system-reminder>") {
            break;
        }
        let prefix = &before_close[..open];
        if !prefix.is_empty() && !prefix.ends_with('\n') {
            break;
        }
        rest = prefix.trim_end();
    }
    (!rest.is_empty()).then_some(rest)
}

/// True when a user-role text block is purely an internal `<system-reminder>`
/// payload injected by the harness rather than user-authored conversation text.
fn is_internal_system_reminder_block(role: &Role, block: &ContentBlock) -> bool {
    *role == Role::User
        && matches!(
            block,
            ContentBlock::Text { text, .. } if visible_user_text(text).is_none()
        )
}

fn block_renders(role: &Role, block: &ContentBlock) -> bool {
    if is_internal_system_reminder_block(role, block) {
        return false;
    }
    match block {
        ContentBlock::ToolReference { .. } | ContentBlock::ProviderNative { .. } => false,
        ContentBlock::OpenAIReasoning { summary, .. } => !summary.is_empty(),
        a2ui @ ContentBlock::A2ui { .. } => a2ui.a2ui_text_card().is_some(),
        _ => true,
    }
}

/// Strip terminal escape sequences before secret redaction and rendering so
/// exported Markdown and HTML transcripts never contain raw ESC/CSI/OSC bytes.
fn strip_export_ansi(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let needs_strip = bytes.iter().enumerate().any(|(index, &byte)| {
        byte == 0x1b || (byte == 0xc2 && bytes.get(index + 1).is_some_and(|&next| (0x80..=0x9f).contains(&next)))
    });
    if needs_strip {
        Cow::Owned(crate::message::strip_ansi_escape_sequences(text))
    } else {
        Cow::Borrowed(text)
    }
}

/// Fence width for a Markdown fenced block that safely encloses `content` even
/// when `content` itself contains triple backticks (e.g. `write`/`edit` diffs).
fn markdown_fence_len(content: &str) -> usize {
    let mut longest = 0usize;
    let mut run = 0usize;
    for byte in content.bytes() {
        if byte == b'`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest.saturating_add(1).max(3)
}

/// Who a message is from. The wire format carries tool results in the user's
/// role, and a message of nothing else is not something the user said.
fn heading(message: &StoredMessage) -> &'static str {
    let shown = || {
        message
            .content
            .iter()
            .filter(|block| block_renders(&message.role, block))
    };
    match message.role {
        Role::Assistant => "Assistant",
        Role::User
            if shown().any(|block| matches!(block, ContentBlock::ToolResult { .. }))
                && !shown().any(|block| matches!(block, ContentBlock::Text { .. })) =>
        {
            "Tool"
        }
        Role::User => "User",
    }
}

/// Stream the redacted, truncated transcript directly into `sink`.
pub(crate) fn stream_export(messages: &[StoredMessage], sink: &mut impl ExportSink) {
    let mut summary_scratch = String::new();
    for message in messages {
        if !message.content.iter().any(|block| block_renders(&message.role, block)) {
            continue;
        }
        sink.begin_message(heading(message));
        for block in &message.content {
            if is_internal_system_reminder_block(&message.role, block) {
                continue;
            }
            match block {
                ContentBlock::Text { text, .. } => {
                    let text = if message.role == Role::User {
                        let Some(visible) = visible_user_text(text) else {
                            continue;
                        };
                        visible
                    } else {
                        text.as_str()
                    };
                    let clean = strip_export_ansi(text);
                    let redacted = crate::message::redact_secrets(&clean);
                    sink.text(&redacted);
                }
                ContentBlock::Reasoning { text } | ContentBlock::ReasoningTrace { text } => {
                    let clean = strip_export_ansi(text);
                    let redacted = crate::message::redact_secrets(&clean);
                    sink.text(&redacted);
                }
                ContentBlock::AnthropicThinking { thinking, .. } => {
                    let clean = strip_export_ansi(thinking);
                    let redacted = crate::message::redact_secrets(&clean);
                    sink.thinking(&redacted);
                }
                ContentBlock::OpenAIReasoning { summary, .. } => {
                    summary_scratch.clear();
                    for (index, item) in summary.iter().enumerate() {
                        if index > 0 {
                            summary_scratch.push('\n');
                        }
                        let clean = strip_export_ansi(item);
                        summary_scratch.push_str(&crate::message::redact_secrets(&clean));
                    }
                    if !summary_scratch.is_empty() {
                        sink.thinking(&summary_scratch);
                    }
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    let clean_name = strip_export_ansi(name);
                    sink.tool_call(&clean_name, input);
                }
                ContentBlock::ToolResult { content, .. } => {
                    let label = if block.tool_result_failed() { "Error" } else { "Result" };
                    let clean = strip_export_ansi(content);
                    let redacted = crate::message::redact_secrets(&clean);
                    if redacted.len() > MAX_TOOL_RESULT_BYTES {
                        sink.tool_result(
                            label,
                            crate::util::truncate_str(&redacted, MAX_TOOL_RESULT_BYTES),
                            Some(redacted.len()),
                        );
                    } else {
                        sink.tool_result(label, &redacted, None);
                    }
                }
                ContentBlock::Image { .. } => sink.placeholder("Image"),
                ContentBlock::Audio { .. } => sink.placeholder("audio"),
                ContentBlock::OpenAICompaction { .. } => sink.placeholder("OpenAI native compaction"),
                ContentBlock::ToolReference { .. } | ContentBlock::ProviderNative { .. } => {}
                a2ui @ ContentBlock::A2ui { .. } => {
                    if let Some(card) = a2ui.a2ui_text_card() {
                        let clean = strip_export_ansi(&card);
                        sink.text(&crate::message::redact_secrets(&clean));
                    }
                }
            }
        }
        sink.end_message();
    }
}

#[cfg(test)]
#[path = "session_export_tests.rs"]
mod tests;
