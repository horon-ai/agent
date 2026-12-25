//! A boundary that cuts through the running turn.
//!
//! One prompt can start hundreds of tool rounds, so its turn alone can outgrow
//! the window. The boundary then lies between two rounds and covers the user's
//! message, which is therefore repeated word for word as the last section of the
//! summary: the model must keep working on what it was asked, not on a retelling.

use super::source_projection::render_bounded_text;
use crate::message::{ContentBlock, Message};
use horon_agent_compaction_core::is_user_intent;

const HEADING: &str = "## Request of the running turn";

/// Longest request repeated whole; a longer one keeps its head and its tail.
const MAX_REQUEST_BYTES: usize = 8 * 1024;

/// How many messages the newest user message and everything after it are.
pub(super) fn messages_since_request(active: &[Message]) -> usize {
    active
        .iter()
        .rposition(is_user_intent)
        .map_or(0, |request| active.len() - request)
}

/// `summary` with the running turn's request at its end when the boundary at
/// `cutoff` covers that request.
///
/// `prior` is the text of the boundary this one replaces. After a first cut the
/// request is no longer among `active` and only `prior` still holds it. An empty
/// summary belongs to a provider-native window, which keeps the user's messages
/// itself.
pub(super) fn with_request(summary: String, active: &[Message], cutoff: usize, prior: Option<&str>) -> String {
    if summary.trim().is_empty() {
        return summary;
    }
    let earlier = prior.and_then(|text| text.rfind(HEADING).map(|start| &text[start..]));
    let request = match active.iter().rposition(is_user_intent) {
        Some(index) if index < cutoff => Some(request_section(&active[index])),
        Some(_) => None,
        None => earlier.map(str::to_string),
    };
    // An emergency summary repeats the text before it, this section included.
    let mut text = match earlier {
        Some(section) => summary.replace(section, "").trim_end().to_string(),
        None => summary,
    };
    if let Some(request) = request {
        text.push_str("\n\n");
        text.push_str(&request);
    }
    text
}

fn request_section(message: &Message) -> String {
    let mut request = String::new();
    let mut attachments = 0usize;
    for block in &message.content {
        match block {
            ContentBlock::Text { text, .. } => {
                if !request.is_empty() {
                    request.push('\n');
                }
                request.push_str(text);
            }
            ContentBlock::Image { .. } | ContentBlock::Audio { .. } => attachments += 1,
            _ => {}
        }
    }
    let mut section = format!(
        "{HEADING}\nThe work above and the messages below belong to this request of the user:\n\n{}",
        render_bounded_text(request.trim(), MAX_REQUEST_BYTES)
    );
    if attachments > 0 {
        section.push_str(&format!(
            "\n\n[{attachments} attachment(s) of this message are no longer in the context]"
        ));
    }
    section
}
