//! Append-only reminders: context that changes during a session reaches the
//! model as a reminder appended to the transcript, never as an edit of an
//! earlier message.
//!
//! A request then always extends the previous one, which is what keeps a
//! provider's prompt cache, and a gateway that continues one upstream
//! conversation per session, on the same conversation. A newer reminder
//! supersedes an older one with the same heading; nothing earlier is rewritten.

use crate::{ContentBlock, Message, Role};

/// Heading that opens the turn-context reminder a session keeps in its
/// transcript.
const TURN_CONTEXT_HEADING: &str = "# Turn context";

const SYSTEM_REMINDER_OPEN: &str = "<system-reminder>\n";

/// Everything a turn-context reminder carries before its body.
const TURN_CONTEXT_OPEN: &str = "<system-reminder>\n# Turn context\nThis replaces any earlier turn context.\n\n";

/// Everything a turn-context reminder carries after its body.
const TURN_CONTEXT_CLOSE: &str = "\n</system-reminder>";

/// The heading line of a `<system-reminder>` text: its first line inside the tag.
fn reminder_heading(text: &str) -> Option<&str> {
    let body = text.strip_prefix(SYSTEM_REMINDER_OPEN)?;
    body.lines().next().filter(|line| !line.trim().is_empty())
}

/// Text of the newest `<system-reminder>` user message whose heading is `heading`.
fn latest_reminder<'a>(messages: &'a [Message], heading: &str) -> Option<&'a str> {
    messages.iter().rev().find_map(|message| {
        if message.role != Role::User {
            return None;
        }
        let [ContentBlock::Text { text, .. }] = message.content.as_slice() else {
            return None;
        };
        (reminder_heading(text) == Some(heading)).then_some(text.as_str())
    })
}

/// The message that brings a transcript's newest reminder of the same heading
/// up to date, or `None` when it already carries `reminder`.
pub fn reminder_update(messages: &[Message], reminder: &str) -> Option<Message> {
    let heading = reminder_heading(reminder)?;
    (latest_reminder(messages, heading) != Some(reminder)).then(|| Message::user(reminder))
}

/// The turn-context reminder to append for this request's dynamic system
/// context, or `None` when the transcript's newest turn context already says
/// the same.
///
/// Context that was present and is now gone is cleared with a `(none)` turn
/// context, so the model does not keep acting on a stale one.
pub fn turn_context_update(messages: &[Message], system_dynamic: &str) -> Option<Message> {
    let body = system_dynamic.trim();
    let latest = latest_reminder(messages, TURN_CONTEXT_HEADING);
    if body.is_empty() && latest.is_none() {
        return None;
    }
    let body = if body.is_empty() { "(none)" } else { body };
    // Compared in place: an unchanged context, the common case, is answered
    // without building the reminder it would have sent.
    let unchanged = latest.is_some_and(|text| {
        text.strip_prefix(TURN_CONTEXT_OPEN)
            .and_then(|rest| rest.strip_suffix(TURN_CONTEXT_CLOSE))
            == Some(body)
    });
    if unchanged {
        return None;
    }
    let mut reminder = String::with_capacity(TURN_CONTEXT_OPEN.len() + body.len() + TURN_CONTEXT_CLOSE.len());
    reminder.push_str(TURN_CONTEXT_OPEN);
    reminder.push_str(body);
    reminder.push_str(TURN_CONTEXT_CLOSE);
    Some(Message::user_owned(reminder))
}

/// Borrowed zero-DOM cache-relevant projection of a [`Message`].
///
/// Excludes `timestamp`, `tool_duration_ms`, history-only
/// [`ContentBlock::ReasoningTrace`] blocks, and positional `cache_control`
/// markers, emitting object keys in `serde_json::Map` (BTreeMap) alphabetical
/// order so serialized bytes match [`crate::cache_relevant_message_value`]
/// byte-for-byte without allocating an intermediate [`serde_json::Value`] tree.
#[derive(Clone, Copy)]
pub struct CacheRelevantMessage<'a>(pub &'a Message);

impl serde::Serialize for CacheRelevantMessage<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("content", &CacheRelevantBlocks(&self.0.content))?;
        map.serialize_entry("role", &self.0.role)?;
        map.end()
    }
}

struct CacheRelevantBlocks<'a>(&'a [ContentBlock]);

impl serde::Serialize for CacheRelevantBlocks<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(None)?;
        for block in self.0 {
            if !matches!(block, ContentBlock::ReasoningTrace { .. }) {
                seq.serialize_element(&CacheRelevantBlock(block))?;
            }
        }
        seq.end()
    }
}

struct CacheRelevantBlock<'a>(&'a ContentBlock);

impl serde::Serialize for CacheRelevantBlock<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        macro_rules! entries {
            (@step $m:expr,) => {};
            (@step $m:expr, ? $k:literal => $v:expr $(, $($rest:tt)*)?) => {
                if let Some(v) = $v {
                    $m.serialize_entry($k, v)?;
                }
                entries!(@step $m, $($($rest)*)?);
            };
            (@step $m:expr, $k:literal => $v:expr $(, $($rest:tt)*)?) => {
                $m.serialize_entry($k, $v)?;
                entries!(@step $m, $($($rest)*)?);
            };
            ($($tt:tt)*) => {{
                let mut map = serializer.serialize_map(None)?;
                entries!(@step map, $($tt)*);
                map.end()
            }};
        }
        match self.0 {
            ContentBlock::Text { text, .. } => entries!("text" => text, "type" => "text"),
            ContentBlock::Reasoning { text } => entries!("text" => text, "type" => "reasoning"),
            ContentBlock::ReasoningTrace { .. } => serializer.serialize_map(Some(0))?.end(),
            ContentBlock::AnthropicThinking { thinking, signature } => {
                entries!("signature" => signature, "thinking" => thinking, "type" => "anthropic_thinking")
            }
            ContentBlock::OpenAIReasoning {
                id,
                summary,
                encrypted_content,
                status,
            } => entries!(
                ? "encrypted_content" => encrypted_content,
                "id" => id,
                ? "status" => status,
                "summary" => summary,
                "type" => "open_a_i_reasoning",
            ),
            ContentBlock::ToolUse {
                id,
                name,
                input,
                thought_signature,
            } => entries!(
                "id" => id,
                "input" => input,
                "name" => name,
                ? "thought_signature" => thought_signature,
                "type" => "tool_use",
            ),
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
                verdict,
            } => entries!(
                "content" => content,
                ? "is_error" => is_error,
                "tool_use_id" => tool_use_id,
                "type" => "tool_result",
                ? "verdict" => verdict,
            ),
            ContentBlock::Image { media_type, data } => {
                entries!("data" => data, "media_type" => media_type, "type" => "image")
            }
            ContentBlock::Audio { format, data } => {
                entries!("data" => data, "format" => format, "type" => "audio")
            }
            ContentBlock::OpenAICompaction {
                encrypted_content,
                window,
            } => entries!(
                "encrypted_content" => encrypted_content,
                "type" => "open_a_i_compaction",
                ? "window" => (!window.is_empty()).then_some(window),
            ),
            ContentBlock::ToolReference { tool_use_id, tool_name } => {
                entries!("tool_name" => tool_name, "tool_use_id" => tool_use_id, "type" => "tool_reference")
            }
            ContentBlock::ProviderNative { provider, item } => {
                entries!("item" => item, "provider" => provider, "type" => "provider_native")
            }
            ContentBlock::A2ui {
                envelopes,
                fallback_text,
            } => entries!(
                "envelopes" => envelopes,
                ? "fallback_text" => fallback_text,
                "type" => "a2ui",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES_A: &str = "# Context Notes\n\nstep one done";
    const NOTES_B: &str = "# Context Notes\n\nstep two done";

    fn turn_context(body: &str) -> String {
        format!(
            "<system-reminder>\n# Turn context\nThis replaces any earlier turn context.\n\n{body}\n</system-reminder>"
        )
    }

    fn assert_user_text(message: &Message, text: &str) {
        assert_eq!(message.role, Role::User);
        match message.content.as_slice() {
            [ContentBlock::Text { text: actual, .. }] => assert_eq!(actual, text),
            other => panic!("expected one text block, got {other:?}"),
        }
    }

    #[test]
    fn turn_context_is_appended_once_and_again_only_when_it_changes() {
        let mut transcript = vec![Message::user("start")];
        let first = turn_context_update(&transcript, NOTES_A).expect("new context is sent");
        assert_user_text(&first, &turn_context(NOTES_A));
        transcript.push(first);
        transcript.push(Message::assistant_text("working"));

        assert!(
            turn_context_update(&transcript, &format!("  {NOTES_A}\n")).is_none(),
            "the same context is not sent twice"
        );

        let changed = turn_context_update(&transcript, NOTES_B).expect("changed context is sent");
        assert_user_text(&changed, &turn_context(NOTES_B));
    }

    #[test]
    fn turn_context_compares_with_the_newest_copy_only() {
        let transcript = vec![
            Message::user(&turn_context(NOTES_A)),
            Message::user(&turn_context(NOTES_B)),
        ];
        let back = turn_context_update(&transcript, NOTES_A).expect("A is not the context in force");
        assert_user_text(&back, &turn_context(NOTES_A));
    }

    #[test]
    fn turn_context_is_cleared_only_after_one_was_sent() {
        assert!(turn_context_update(&[Message::user("start")], " \n").is_none());

        let mut transcript = vec![Message::user(&turn_context(NOTES_A))];
        let cleared = turn_context_update(&transcript, "").expect("stale context is cleared");
        assert_user_text(&cleared, &turn_context("(none)"));
        transcript.push(cleared);
        assert!(turn_context_update(&transcript, "").is_none(), "cleared once");
    }

    #[test]
    fn reminders_with_other_headings_do_not_count_as_turn_context() {
        let transcript = vec![
            Message::user(&turn_context(NOTES_A)),
            Message::user("<system-reminder>\n# Memory Summary\n\nfacts\n</system-reminder>"),
        ];
        assert!(turn_context_update(&transcript, NOTES_A).is_none());

        let memory = "<system-reminder>\n# Memory Summary\n\nfacts\n</system-reminder>";
        assert!(
            reminder_update(&transcript, memory).is_none(),
            "the same summary is not sent twice"
        );
        let newer = "<system-reminder>\n# Memory Summary\n\nmore facts\n</system-reminder>";
        assert_user_text(
            &reminder_update(&transcript, newer).expect("a changed summary is sent"),
            newer,
        );
    }

    #[test]
    fn cache_relevant_message_matches_dom_projection_for_all_block_variants() {
        use crate::{CacheControl, ToolDefinition, ToolVerdict, cache_relevant_message_hashes};
        use horon_agent_time::Timestamp;
        use serde_json::json;

        let msg = Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Text {
                    text: "hello".into(),
                    cache_control: Some(CacheControl::ephemeral(Some("1h".into()))),
                },
                ContentBlock::Reasoning { text: "r".into() },
                ContentBlock::ReasoningTrace { text: "dropped".into() },
                ContentBlock::AnthropicThinking {
                    thinking: "t".into(),
                    signature: "sig".into(),
                },
                ContentBlock::OpenAIReasoning {
                    id: "rs_1".into(),
                    summary: vec!["s".into()],
                    encrypted_content: Some("enc".into()),
                    status: Some("completed".into()),
                },
                ContentBlock::OpenAIReasoning {
                    id: "rs_2".into(),
                    summary: vec![],
                    encrypted_content: None,
                    status: None,
                },
                ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "read".into(),
                    input: json!({"b": 2, "a": 1}),
                    thought_signature: Some("tsig".into()),
                },
                ContentBlock::ToolResult {
                    tool_use_id: "c1".into(),
                    content: "ok".into(),
                    is_error: Some(false),
                    verdict: Some(ToolVerdict::Ok),
                },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "AA".into(),
                },
                ContentBlock::Audio {
                    format: "wav".into(),
                    data: "BB".into(),
                },
                ContentBlock::OpenAICompaction {
                    encrypted_content: "e1".into(),
                    window: vec![json!({"type": "message"})],
                },
                ContentBlock::OpenAICompaction {
                    encrypted_content: "e2".into(),
                    window: vec![],
                },
                ContentBlock::ToolReference {
                    tool_use_id: "c1".into(),
                    tool_name: "mcp__x".into(),
                },
                ContentBlock::ProviderNative {
                    provider: "openai".into(),
                    item: json!({"type": "web_search_call"}),
                },
                ContentBlock::A2ui {
                    envelopes: vec![json!({"version": "1.0"})],
                    fallback_text: Some("card".into()),
                },
            ],
            timestamp: Some(Timestamp::now()),
            tool_duration_ms: Some(123),
        };

        // Independent DOM reference built directly from `Message` serialization.
        let mut dom = serde_json::to_value(&msg).expect("serialize message");
        let obj = dom.as_object_mut().expect("object");
        obj.remove("timestamp");
        obj.remove("tool_duration_ms");
        let blocks = obj.get_mut("content").and_then(|v| v.as_array_mut()).expect("content");
        blocks.retain(|b| b.get("type").and_then(|v| v.as_str()) != Some("reasoning_trace"));
        for block in blocks.iter_mut() {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                block.as_object_mut().expect("block").remove("cache_control");
            }
        }
        let expected_json = serde_json::to_string(&dom).expect("dom json");
        let actual_json = serde_json::to_string(&CacheRelevantMessage(&msg)).expect("zero-dom json");
        assert_eq!(actual_json, expected_json);

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&expected_json, &mut hasher);
        let expected_hash = std::hash::Hasher::finish(&hasher);
        assert_eq!(cache_relevant_message_hashes(&[msg]), vec![expected_hash]);

        let tool = ToolDefinition::new(
            "search",
            "Find matching files.",
            json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        );
        let expected_tool_json = r#"{"description":"Find matching files.","input_schema":{"properties":{"q":{"type":"string"}},"type":"object"},"name":"search"}"#;
        assert_eq!(tool.prompt_chars(), expected_tool_json.len());
        assert_eq!(
            tool.prompt_token_estimate(),
            horon_agent_token_estimate::estimate_tokens(expected_tool_json)
        );
    }
}
