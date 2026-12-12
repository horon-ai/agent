//! Durable memory epochs carried by session metadata.
//!
//! A position counts canonical history messages *before* the boundary, the same
//! coordinate the memory backends' retention cursors use. The lists are empty on
//! sessions written before they existed and are omitted from the wire when empty.

use serde::{Deserialize, Serialize};

/// One span of a session's canonical history during which memory was off.
///
/// `start_position` is the 0-based index of the first excluded message and
/// `end_position` the index of the first message after the span. `None` means
/// memory was still off at the end of the recorded history, so everything
/// appended after it is excluded too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryOffRange {
    pub start_position: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_position: Option<usize>,
}

impl MemoryOffRange {
    /// Whether `position` (a message index) is inside this off span.
    pub fn contains(&self, position: usize) -> bool {
        position >= self.start_position && self.end_position.is_none_or(|end| position < end)
    }

    /// Whether the span still runs at the end of the recorded history.
    pub fn is_open(&self) -> bool {
        self.end_position.is_none()
    }
}

/// One span of a session's canonical history that ran in one working directory.
///
/// The last epoch whose `start_position` is not after a message's index names
/// the directory that message belongs to. A session recorded before this field
/// existed has no epochs; a reader then falls back to `working_dir`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingDirEpoch {
    pub dir: String,
    pub start_position: usize,
}

impl WorkingDirEpoch {
    /// Whether this epoch covers a message index.
    pub fn covers(&self, position: usize) -> bool {
        position >= self.start_position
    }
}
