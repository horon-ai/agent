//! Durable memory epochs: off spans and project boundaries tied to history
//! positions.
//!
//! A position counts canonical history messages *before* the boundary, which is
//! the same coordinate the memory backends' retention cursors use
//! (`active_history_offset() + active_context().len()` at the end of history).
//! Recording a transition here only edits the session; the next session save
//! persists the lists in the same metadata record as the transcript events, so a
//! turn and the boundary that excludes it cannot be stored separately.

use super::Session;
use horon_agent_session_store::{MemoryOffRange, WorkingDirEpoch};

impl Session {
    /// Position one past the last canonical history message.
    pub fn history_end_position(&self) -> usize {
        self.active_history_offset() + self.active_context().len()
    }

    /// History spans excluded from every memory backend because memory was off.
    pub fn memory_off_ranges(&self) -> &[MemoryOffRange] {
        &self.memory_off_ranges
    }

    /// The working directories this session's history ran in, oldest first.
    pub fn working_dir_epochs(&self) -> &[WorkingDirEpoch] {
        &self.working_dir_epochs
    }

    /// Whether memory was on for the canonical message at `position`.
    pub fn memory_on_at(&self, position: usize) -> bool {
        !self.memory_off_ranges.iter().any(|range| range.contains(position))
    }

    /// The working directory the canonical message at `position` was recorded
    /// under.
    ///
    /// A session written before epochs existed has none; it falls back to the
    /// session's current `working_dir`, as it did before the field existed.
    pub fn working_dir_at(&self, position: usize) -> Option<&str> {
        if let Some(epoch) = self
            .working_dir_epochs
            .iter()
            .rev()
            .find(|epoch| epoch.covers(position))
        {
            return Some(epoch.dir.as_str());
        }
        if self.working_dir_epochs.is_empty() {
            return self.working_dir.as_deref();
        }
        None
    }

    /// Whether the epoch lists in memory are the ones last saved.
    ///
    /// A summarizer running in this process must skip a session whose epochs are
    /// not saved yet: the on-disk metadata would not carry the off span or the
    /// project boundary that the new summary has to honor.
    pub fn memory_epochs_saved(&self) -> bool {
        self.event_state.metadata.as_ref().is_some_and(|saved| {
            saved.memory_off_ranges == self.memory_off_ranges && saved.working_dir_epochs == self.working_dir_epochs
        })
    }

    /// Start excluding history from `position` because memory is off.
    ///
    /// Repeating an off transition while the last span is still open changes
    /// nothing, and a position before the last boundary is clamped so the spans
    /// stay ordered.
    pub fn record_memory_off(&mut self, position: usize) {
        if self.memory_off_ranges.last().is_some_and(MemoryOffRange::is_open) {
            return;
        }
        let floor = self
            .memory_off_ranges
            .last()
            .and_then(|range| range.end_position)
            .unwrap_or(0);
        if self.memory_off_ranges.is_empty() {
            self.memory_off_ranges.reserve_exact(1);
        }
        self.memory_off_ranges.push(MemoryOffRange {
            start_position: position.max(floor),
            end_position: None,
        });
    }

    /// Stop excluding history from `position` because memory is on again.
    pub fn record_memory_on(&mut self, position: usize) {
        if let Some(last) = self.memory_off_ranges.last_mut()
            && last.end_position.is_none()
        {
            last.end_position = Some(position.max(last.start_position));
        }
    }

    /// Record that history from `position` ran in `dir`.
    ///
    /// A repeated directory is not a new epoch, and the position is clamped to
    /// the previous epoch so the list stays ordered oldest first.
    pub fn record_working_dir_epoch(&mut self, position: usize, dir: &str) {
        let dir = dir.trim();
        if dir.is_empty() {
            return;
        }
        let position = self
            .working_dir_epochs
            .last()
            .map_or(position, |epoch| position.max(epoch.start_position));
        if self.working_dir_epochs.last().is_some_and(|last| last.dir == dir) {
            return;
        }
        if self.working_dir_epochs.is_empty() {
            self.working_dir_epochs.reserve_exact(1);
        }
        self.working_dir_epochs.push(WorkingDirEpoch {
            dir: dir.to_string(),
            start_position: position,
        });
    }

    /// Record one transition: the memory switch and, when given, the new
    /// working directory.
    pub fn record_memory_epoch(&mut self, position: usize, memory_on: bool, working_dir: Option<&str>) {
        if let Some(dir) = working_dir {
            self.record_working_dir_epoch(position, dir);
        }
        if memory_on {
            self.record_memory_on(position);
        } else {
            self.record_memory_off(position);
        }
    }
}
