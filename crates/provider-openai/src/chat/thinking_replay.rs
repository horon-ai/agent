//! Thinking blocks an Anthropic endpoint no longer accepts.
//!
//! The endpoint signs a thinking block over the system prompt, the tools and
//! the messages before it, and current models refuse the whole request when that
//! part of the conversation changed: an edited AGENTS.md, a new skill, another
//! persona or tool profile. The same history would be refused on every later
//! request, so the blocks it held are left out from then on. Only the earlier
//! reasoning is lost; text, tool calls and results stay.

use horon_agent_message_types::{ContentBlock, Message};
use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

#[derive(Debug, Default)]
pub(super) struct RetiredThinking {
    blocks: Mutex<HashSet<u64>>,
}

impl RetiredThinking {
    /// `messages` without the blocks an earlier request was refused for.
    pub(super) fn without_retired<'a>(&self, messages: &'a [Message]) -> Cow<'a, [Message]> {
        let retired = self.blocks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let is_retired = |block: &ContentBlock| block_key(block).is_some_and(|key| retired.contains(&key));
        if retired.is_empty() || !messages.iter().flat_map(|message| &message.content).any(is_retired) {
            return Cow::Borrowed(messages);
        }
        let mut kept = messages.to_vec();
        for message in &mut kept {
            message.content.retain(|block| !is_retired(block));
        }
        Cow::Owned(kept)
    }

    /// Whether the refusal was about replayed thinking and this call retired
    /// blocks of `messages`, so the request is worth sending once more.
    pub(super) fn retire(&self, status: u16, error_body: &str, messages: &[Message]) -> bool {
        let error = error_body.to_ascii_lowercase();
        if status != 400 || !error.contains("thinking") || !(error.contains("signature") || error.contains("modified"))
        {
            return false;
        }
        let mut retired = self.blocks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let known = retired.len();
        retired.extend(
            messages
                .iter()
                .flat_map(|message| &message.content)
                .filter_map(block_key),
        );
        retired.len() > known
    }
}

/// The identity of a replayable thinking block: what the endpoint signed.
fn block_key(block: &ContentBlock) -> Option<u64> {
    let ContentBlock::ProviderNative { item, .. } = block else {
        return None;
    };
    let field = match item.get("type")?.as_str()? {
        "thinking" => "signature",
        "redacted_thinking" => "data",
        _ => return None,
    };
    let mut hasher = DefaultHasher::new();
    item.get(field)?.as_str()?.hash(&mut hasher);
    Some(hasher.finish())
}
