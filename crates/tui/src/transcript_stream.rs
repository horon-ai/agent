//! The answer and the thought still streaming, and the lines drawn meanwhile.

use std::cmp::Ordering;

use super::{Item, Reasoned, Streaming, Transcript, next_items_generation};

/// A committed block that is still streaming.
///
/// A line the reader has to see now (what a command answered, a refusal, a
/// message they queued) can arrive in the middle of a block. The block is
/// committed so the line is drawn under it, and what still arrives for it goes
/// on in the same item: where the line happened to arrive never cuts the text.
#[derive(Debug)]
pub(super) struct Growing {
    /// The item the block was committed as.
    index: usize,
    /// The message an answer belongs to, as its deltas name it.
    message_id: Option<String>,
}

impl Growing {
    /// The same block after the item at `removed` left the list.
    pub(super) fn after_removal(mut self, removed: usize) -> Option<Self> {
        match removed.cmp(&self.index) {
            Ordering::Less => self.index -= 1,
            Ordering::Equal => return None,
            Ordering::Greater => {}
        }
        Some(self)
    }
}

impl Transcript {
    /// Draw `item` under whatever is streaming, without ending it.
    pub(super) fn push_aside(&mut self, item: Item) {
        let message_id = self.streaming.message_id.clone();
        let before = self.items.len();
        self.commit_open();
        // Nothing was open: a block already growing above keeps growing.
        if self.items.len() > before {
            self.growing = Some(Growing {
                index: self.items.len() - 1,
                message_id,
            });
        }
        self.push_item(item, None);
    }

    /// Append streamed assistant text.
    ///
    /// A delta that carries a different message id than the open message starts
    /// a new one, which is how one turn's several messages stay separate
    /// without waiting for `TextDone`.
    pub fn text_delta(&mut self, message_id: Option<&str>, text: &str) {
        self.finish_reasoning();
        if let Some(index) = self.growing_answer(message_id) {
            self.edit_text(index, |held| held.push_str(text));
            return;
        }
        self.stop_growing();
        if self.streaming.message_id.as_deref() != message_id {
            if self.streaming.open {
                self.finish_stream();
            }
            self.streaming.message_id = message_id.map(str::to_string);
        }
        self.streaming.open = true;
        self.streaming.text.push_str(text);
    }

    /// Replace the open message's text.
    ///
    /// An empty replacement retracts it, including one that was already
    /// completed: providers retry, and the client must not keep text the model
    /// withdrew.
    pub fn text_replace(&mut self, message_id: Option<&str>, text: &str) {
        if let Some(index) = self.growing_answer(message_id) {
            if text.is_empty() {
                self.remove_item(index);
            } else {
                self.edit_text(index, |held| *held = text.to_string());
            }
            return;
        }
        self.stop_growing();
        if self.streaming.open && self.streaming.message_id.as_deref() != message_id {
            self.finish_stream();
        }
        if text.is_empty() {
            let retracts_open = self.streaming.open && self.streaming.message_id.as_deref() == message_id;
            if retracts_open {
                self.streaming = Streaming::default();
                return;
            }
            if let Some(index) = self.last_assistant_index() {
                self.remove_item(index);
            }
            return;
        }
        self.streaming.open = true;
        self.streaming.message_id = message_id.map(str::to_string);
        self.streaming.text.clear();
        self.streaming.text.push_str(text);
    }

    /// A message ended; the next delta starts a new one.
    pub fn text_done(&mut self) {
        self.finish_stream();
    }

    /// Reasoning text arrived for the message being assembled.
    ///
    /// Dropped when the setting is off, and dropped rather than buffered: a
    /// client that keeps it anyway pays for tokens it will never draw.
    pub fn reasoning_delta(&mut self, text: &str) {
        if !self.show_reasoning {
            return;
        }
        if let Some(index) = self.growing_thought() {
            self.edit_text(index, |held| held.push_str(text));
            return;
        }
        self.stop_growing();
        // Accumulate. Reasoning commits at a boundary (`reasoning_done`, a tool
        // call, or the first answer delta), never on the next delta: a provider
        // streams a thought as many deltas, and committing each one would leave
        // one item per chunk instead of one per thought.
        self.reasoned.text.push_str(text);
        self.reasoned.open = true;
    }

    /// Reasoning ended for the current step.
    pub fn reasoning_done(&mut self) {
        if self.growing_thought().is_some() {
            self.stop_growing();
        }
        self.finish_reasoning();
    }

    /// Commit the open reasoning, dropping an empty one.
    pub(super) fn finish_reasoning(&mut self) {
        if !self.reasoned.open {
            return;
        }
        let reasoned: Reasoned = std::mem::take(&mut self.reasoned);
        if !reasoned.text.trim().is_empty() {
            self.push_item(Item::Reasoning(reasoned.text), None);
        }
    }

    /// Commit the open streaming message, dropping an empty one.
    pub fn finish_stream(&mut self) {
        self.stop_growing();
        self.commit_open();
    }

    /// Bytes streamed so far for the current answer and thought, drawn as open
    /// blocks or as an item that still grows.
    pub(crate) fn streamed(&self) -> (usize, usize) {
        let grown = self.growing.as_ref().and_then(|block| self.items.get(block.index));
        let answer = match grown {
            Some(Item::Assistant(text)) => Some(text.as_str()),
            _ => self.open_text(),
        };
        let thought = match grown {
            Some(Item::Reasoning(text)) => Some(text.as_str()),
            _ => self.open_reasoning(),
        };
        (answer.map_or(0, str::len), thought.map_or(0, str::len))
    }

    /// The items before the block that still grows: their text is final.
    pub(crate) fn settled_items(&self) -> &[Item] {
        let end = self.growing.as_ref().map_or(self.items.len(), |block| block.index);
        &self.items[..end]
    }

    fn commit_open(&mut self) {
        self.finish_reasoning();
        if !self.streaming.open {
            return;
        }
        let streaming = std::mem::take(&mut self.streaming);
        if !streaming.text.trim().is_empty() {
            self.push_item(Item::Assistant(streaming.text), None);
        }
    }

    fn growing_answer(&self, message_id: Option<&str>) -> Option<usize> {
        let block = self.growing.as_ref()?;
        let answers = matches!(self.items.get(block.index), Some(Item::Assistant(_)));
        (answers && block.message_id.as_deref() == message_id).then_some(block.index)
    }

    fn growing_thought(&self) -> Option<usize> {
        let block = self.growing.as_ref()?;
        matches!(self.items.get(block.index), Some(Item::Reasoning(_))).then_some(block.index)
    }

    /// The block is complete, so a reader that waited for its text may take it.
    fn stop_growing(&mut self) {
        if self.growing.take().is_some() {
            self.items_generation = next_items_generation();
        }
    }

    fn edit_text(&mut self, index: usize, edit: impl FnOnce(&mut String)) {
        if let Some(Item::Assistant(text) | Item::Reasoning(text)) = self.items.get_mut(index) {
            edit(text);
            self.items_generation = next_items_generation();
            self.mark_changed(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_drawn_while_an_answer_streams_never_cuts_it() {
        let mut transcript = Transcript::new();
        transcript.push_user("q");
        transcript.text_delta(Some("m1"), "line 10 of the l");
        transcript.push_notice("/resume works once the turn ends");
        transcript.push_queued("later");
        transcript.text_delta(Some("m1"), "ong answer");
        assert_eq!(transcript.settled_items(), &[Item::User("q".to_string())]);
        transcript.retract_queued("later", 0);
        transcript.text_done();
        transcript.text_delta(Some("m2"), "next");
        transcript.text_done();
        assert_eq!(
            transcript.items(),
            &[
                Item::User("q".to_string()),
                Item::Assistant("line 10 of the long answer".to_string()),
                Item::Notice("/resume works once the turn ends".to_string()),
                Item::Assistant("next".to_string()),
            ]
        );
    }
}
