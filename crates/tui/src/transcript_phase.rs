//! Where a tool call stands between its start and its result.
//!
//! A call is drawn as preparing while its arguments arrive, as running once
//! the harness says it executes, and with its result when one comes. A turn can
//! end before that result: the reader stopped it, the provider failed, or the
//! connection died. The call is then closed with one of two fixed sentences,
//! so the renderer can say "cancelled" for the reader's own stop and a neutral
//! "ended" for everything else without a new state in [`ToolState`].

use super::{Item, ToolCall, ToolState, Transcript};
use crate::prompts::Approval;
use crate::tool_line;

/// Calls that run other tools: what such a tool asks for is its own request,
/// under its own name, while the list holds only the call around it.
const DISPATCHERS: [&str; 2] = ["toolbox", "codemode"];

/// What a tool line says when its turn ended before its result arrived, for
/// any reason but the reader stopping it.
///
/// Neutral on purpose: a failed provider and a dead connection end calls the
/// same way, and neither says anything about the tool itself.
pub const TURN_ENDED: &str = "the turn ended before this call reported";

/// What a tool line says when the reader stopped the turn it ran in.
pub const TURN_STOPPED: &str = "the turn was stopped before this call reported";

impl Transcript {
    /// Note that the call `call_id` started executing.
    ///
    /// An unknown id records nothing: the result still finds or makes the line.
    pub fn tool_exec(&mut self, call_id: &str) {
        let found = self
            .items
            .iter_mut()
            .enumerate()
            .rev()
            .find(|(_, item)| matches!(item, Item::Tool(call) if call.is_call(call_id)));
        if let Some((index, Item::Tool(call))) = found
            && !call.executing
        {
            call.executing = true;
            self.mark_changed(index);
        }
    }

    /// The call a request for the tool `action` holds, when only one can be.
    ///
    /// For a daemon older than protocol 1.34, whose event names no call. One that
    /// waits for the answer inside the call writes no refusal either, so no line
    /// names the request. The request arrives while the call it holds
    /// runs, so a tool with one running call asks about that one. With a second
    /// one, or beside a call that runs other tools, nothing is certain.
    pub(crate) fn call_held_for(&self, action: &str) -> Option<String> {
        let running = || {
            self.items.iter().filter_map(|item| match item {
                Item::Tool(call) if call.state == ToolState::Running => Some(call),
                _ => None,
            })
        };
        if running().any(|call| DISPATCHERS.contains(&call.name.as_str())) {
            return None;
        }
        let mut named = running().filter(|call| call.name == action && !call.call_id.is_empty());
        let held: &ToolCall = named.next()?;
        named.next().is_none().then(|| held.call_id.clone())
    }

    /// What `approval` lets run, when that is certain: the summary the event
    /// carried, or the arguments of the call it is about.
    pub(crate) fn approval_target(&self, approval: &Approval) -> Option<String> {
        if let Some(summary) = approval.summary.as_deref() {
            return Some(tool_line::one_line(summary)).filter(|text| !text.is_empty());
        }
        self.argument_summary_for_request(&approval.request_id).or_else(|| {
            let held = approval.call_id.as_deref()?;
            self.items.iter().find_map(|item| match item {
                Item::Tool(call) if call.is_call(held) => {
                    // A tool with no telling argument is described by all of them.
                    tool_line::summarize(&call.input)
                        .or_else(|| Some(tool_line::one_line(&call.input)).filter(|text| !text.is_empty()))
                }
                _ => None,
            })
        })
    }

    /// Move the start mark of the call `call_id` back by `ago`, so the call
    /// reads as having run that long: its finished card says how long it took.
    ///
    /// For the offline gallery, whose fixtures replay a session in an instant
    /// but must still show the times a real one shows. An unknown id changes
    /// nothing.
    pub(crate) fn started_ago(&mut self, call_id: &str, ago: std::time::Duration) {
        if let Some(start) = self.starts.iter_mut().find(|start| start.call_id == call_id) {
            start.at = start.at.checked_sub(ago).unwrap_or(start.at);
        }
    }

    /// End every tool line that never reported a result.
    ///
    /// `stopped` says the reader interrupted the turn; any other end (a failed
    /// provider, a lost connection, a turn that finished without the result)
    /// closes the line with the neutral sentence. Either way the line stops
    /// saying `running` for the rest of the session.
    pub fn end_running_tools(&mut self, stopped: bool) {
        let sentence = if stopped { TURN_STOPPED } else { TURN_ENDED };
        let mut first = None;
        for (index, item) in self.items.iter_mut().enumerate() {
            if let Item::Tool(call) = item
                && call.state == ToolState::Running
            {
                call.state = ToolState::Failed(sentence.to_string());
                self.stamps[index] = super::next_items_generation();
                first.get_or_insert(index);
            }
        }
        self.changed_from = self.changed_from.into_iter().chain(first).min();
        // The call can never finish now, so its start mark is dead weight; a
        // late replay of its result must not invent a duration either.
        let items = &self.items;
        self.starts.retain(|start| {
            items.iter().any(|item| {
                matches!(item, Item::Tool(call) if call.state == ToolState::Running
                    && ((!start.call_id.is_empty() && call.call_id == start.call_id)
                        || (start.call_id.is_empty() && call.name == start.name)))
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(transcript: &Transcript, index: usize) -> ToolState {
        match &transcript.items()[index] {
            Item::Tool(call) => call.state.clone(),
            other => panic!("not a tool line: {other:?}"),
        }
    }

    #[test]
    fn a_call_is_executing_only_after_the_harness_says_so() {
        let mut transcript = Transcript::new();
        transcript.tool_start("call-1", "bash");
        transcript.tool_input("call-1", "{\"command\":\"ls\"}");
        let Item::Tool(call) = &transcript.items()[0] else {
            unreachable!()
        };
        assert!(!call.executing);
        transcript.tool_exec("call-1");
        let Item::Tool(call) = &transcript.items()[0] else {
            unreachable!()
        };
        assert!(call.executing);
    }

    #[test]
    fn a_stopped_turn_and_an_ended_turn_close_running_calls_differently() {
        let mut stopped = Transcript::new();
        stopped.tool_start("call-1", "bash");
        stopped.end_running_tools(true);
        assert_eq!(state(&stopped, 0), ToolState::Failed(TURN_STOPPED.to_string()));

        let mut ended = Transcript::new();
        ended.tool_start("call-1", "bash");
        ended.end_running_tools(false);
        assert_eq!(state(&ended, 0), ToolState::Failed(TURN_ENDED.to_string()));
    }
}
