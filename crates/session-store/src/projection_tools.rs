//! Check the tool chain and the user request retained by a compaction boundary.
use crate::*;
use horon_agent_message_types::ContentBlock;
use std::collections::BTreeSet;

/// Returns the last stored user-content position. Legacy import owns assigning
/// display roles to old synthetic prompts; rendered-index policy stays outside.
pub(crate) fn validate_tools(messages: &[ProjectedMessage], cut: Option<usize>) -> Result<Option<usize>, StoreError> {
    let mut pending = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut latest_user = None;
    for (index, item) in messages.iter().enumerate() {
        if cut == Some(index) && !pending.is_empty() {
            return Err(broken("cut splits an outstanding tool group"));
        }
        if item.message.carries_user_intent() {
            latest_user = Some(index);
        }
        for block in &item.message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => {
                    if id.is_empty() || !seen.insert(id) {
                        return Err(broken("empty or duplicate tool call identity"));
                    }
                    pending.insert(id);
                }
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    if !pending.remove(tool_use_id) {
                        return Err(broken("orphan, reordered or duplicate tool result"));
                    }
                }
                ContentBlock::ToolReference { tool_use_id, .. } => {
                    if !seen.contains(tool_use_id) {
                        return Err(broken("tool reference has no preceding call"));
                    }
                }
                _ => {}
            }
        }
    }
    if cut == Some(messages.len()) && !pending.is_empty() {
        return Err(broken("cut drops active tool calls"));
    }
    Ok(latest_user)
}

fn broken(message: &str) -> StoreError {
    StoreError::invalid_request(StoreErrorCode::BrokenToolChain, message)
}
