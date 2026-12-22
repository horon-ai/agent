//! Writer-local tool identities only; no message text or checkpoint history copy.
use crate::*;
use horon_agent_message_types::ContentBlock;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct ToolHistory {
    seen: BTreeSet<String>,
    pending: BTreeSet<String>,
}

impl ToolHistory {
    pub fn from_messages(messages: &[ProjectedMessage]) -> Result<Self, StoreError> {
        let mut state = Self::default();
        for message in messages {
            state.append(&message.message)?;
        }
        Ok(state)
    }

    pub fn append(&mut self, message: &horon_agent_session_types::StoredMessage) -> Result<(), StoreError> {
        for block in &message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => {
                    if id.is_empty() || !self.seen.insert(id.clone()) {
                        return Err(broken("empty or duplicate tool call identity"));
                    }
                    self.pending.insert(id.clone());
                }
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    if !self.pending.remove(tool_use_id) {
                        return Err(broken("orphan, reordered or duplicate tool result"));
                    }
                }
                ContentBlock::ToolReference { tool_use_id, .. } => {
                    if !self.seen.contains(tool_use_id) {
                        return Err(broken("tool reference has no preceding call"));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn broken(message: &str) -> StoreError {
    StoreError::invalid_request(StoreErrorCode::BrokenToolChain, message)
}
