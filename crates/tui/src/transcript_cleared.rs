//! The conversation behind the pane: what `/clear` took off the screen, then
//! what is on it.
//!
//! `/clear` empties the pane only. The session keeps its messages, so `/copy`,
//! `/links`, `/note` and `/voice read` still reach them here.

use super::{Item, Transcript};

impl Transcript {
    /// Empty the pane and keep its messages within reach.
    pub fn clear_pane(&mut self) {
        let mut cleared = std::mem::take(&mut self.cleared);
        let rows = std::mem::take(&mut self.items).into_iter();
        cleared.extend(
            rows.zip(std::mem::take(&mut self.stored))
                .filter(|(item, _)| matches!(item, Item::User(_) | Item::Assistant(_) | Item::A2ui(_))),
        );
        self.clear();
        self.cleared = cleared;
    }

    /// Every message of the conversation in order, with the stored message each
    /// came from.
    pub(crate) fn conversation(&self) -> impl DoubleEndedIterator<Item = (&Item, Option<&str>)> {
        self.cleared
            .iter()
            .map(|(item, stored)| (item, stored.as_deref()))
            .chain(self.items.iter().zip(self.stored.iter().map(Option::as_deref)))
    }

    /// How many messages of [`Self::conversation`] are off the pane.
    pub(crate) fn cleared_len(&self) -> usize {
        self.cleared.len()
    }
}
