//! Ids that name one tool call in the whole session.
//!
//! The log finds a call and its result by the call's id. Some model servers
//! count the calls of each response from zero, or send no id at all and get
//! such a count from the wire layer, so the second round repeats the ids of the
//! first. Those calls get a new id here, before anything else sees them.

use crate::message::StreamEvent;
use crate::session::Session;

/// The ids one model response used that the session already had.
#[derive(Default)]
pub(super) struct CallIds {
    renamed: Vec<(String, String)>,
}

impl CallIds {
    /// `event` with ids that are free in `session`, and the call its input
    /// belongs to. `current` is the call that input without an id belongs to.
    pub(super) fn enter(
        &mut self,
        mut event: StreamEvent,
        current: Option<&String>,
        session: &Session,
    ) -> (StreamEvent, Option<String>) {
        if let StreamEvent::ToolUseStart { id, .. } = &event
            && !self.renamed.iter().any(|(sent, _)| sent == id)
            && session.has_tool_call(id)
        {
            self.renamed.push((id.clone(), crate::id::new_id("call")));
        }
        if let StreamEvent::ToolUseStart { id, .. }
        | StreamEvent::ToolInputDeltaFor { id, .. }
        | StreamEvent::ToolUseEndFor { id }
        | StreamEvent::ToolUseSignatureFor { id, .. }
        | StreamEvent::ToolResult { tool_use_id: id, .. } = &mut event
            && let Some((_, free)) = self.renamed.iter().find(|(sent, _)| *sent == *id)
        {
            id.clone_from(free);
        }
        let input_for = match &event {
            StreamEvent::ToolInputDeltaFor { id, .. } | StreamEvent::ToolUseEndFor { id } => Some(id.clone()),
            StreamEvent::ToolInputDelta(_) | StreamEvent::ToolUseEnd => current.cloned(),
            _ => None,
        };
        (event, input_for)
    }
}

#[cfg(test)]
#[path = "call_ids_tests.rs"]
mod tests;
