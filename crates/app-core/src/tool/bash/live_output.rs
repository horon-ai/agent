//! What a foreground command printed so far, for the moment it outlasts its
//! timeout and goes on as a background task.
//!
//! Its complete output is collected in memory and written when it ends. Until
//! then its lines are added to the task's output file as they come, so a build
//! that takes ten minutes can be followed and a question can be seen.

use super::{ProgressLineUpdate, apply_progress_update};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Output kept for the output file before there is one.
const RECENT_BYTES: usize = 256 * 1024;

/// How much of the output the result of a timed-out call repeats.
const SHOWN_LINES: usize = 30;
const SHOWN_BYTES: usize = 4000;

/// Progress and output of a foreground command that may be promoted to a
/// background task if it exceeds the foreground timeout.
///
/// Before promotion there is no task to attach progress to, so only the most
/// recent update is kept. When the command is promoted, `attach_task` flushes
/// that pending update so the task row starts at the real percentage instead
/// of 0%, and later updates stream directly to the background manager.
pub(super) struct PromotedCommand {
    task_id: OnceLock<String>,
    pending: Mutex<Option<ProgressLineUpdate>>,
    printed: Mutex<Printed>,
    created: Instant,
    last_activity_ms: AtomicU64,
}

impl Default for PromotedCommand {
    fn default() -> Self {
        Self {
            task_id: OnceLock::new(),
            pending: Mutex::new(None),
            printed: Mutex::new(Printed::default()),
            created: Instant::now(),
            last_activity_ms: AtomicU64::new(0),
        }
    }
}

#[derive(Default)]
struct Printed {
    recent: String,
    /// The last line, as long as it has no end.
    unfinished: String,
    file: Option<std::fs::File>,
}

impl PromotedCommand {
    pub(super) async fn record(&self, update: ProgressLineUpdate) {
        let direct = {
            let mut pending = self.pending.lock().unwrap_or_else(|error| error.into_inner());
            if self.task_id.get().is_none() {
                *pending = Some(update);
                None
            } else {
                Some(update)
            }
        };
        if let Some(update) = direct
            && let Some(task_id) = self.task_id.get()
        {
            apply_progress_update(task_id, update).await;
        }
    }

    fn note_activity(&self) {
        let elapsed_ms = self.created.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        self.last_activity_ms.store(elapsed_ms, Ordering::Relaxed);
    }

    /// How long has passed since the command last delivered output bytes.
    pub(super) fn idle_for(&self) -> Duration {
        let now_ms = self.created.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let last_ms = self.last_activity_ms.load(Ordering::Relaxed);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    /// Add a complete line of output.
    pub(super) fn print(&self, line: &str) {
        self.note_activity();
        let mut printed = self.printed.lock().unwrap_or_else(|error| error.into_inner());
        printed.unfinished.clear();
        if let Some(file) = printed.file.as_mut() {
            // The complete output is written once the command ends, so a full
            // disk here costs only the view of a running task.
            if let Err(error) = writeln!(file, "{line}") {
                crate::logging::warn(&format!("output of a running task was not written: {error}"));
                printed.file = None;
            }
            return;
        }
        printed.recent.push_str(line);
        printed.recent.push('\n');
        if printed.recent.len() > 2 * RECENT_BYTES {
            let from = printed.recent.len() - RECENT_BYTES;
            let cut = printed.recent.as_bytes()[from..].iter().position(|byte| *byte == b'\n');
            let cut = cut.map_or(printed.recent.len(), |offset| from + offset + 1);
            printed.recent.drain(..cut);
        }
    }

    pub(super) fn print_unfinished(&self, line: &[u8]) {
        if line.is_empty() {
            return;
        }
        self.note_activity();
        let mut printed = self.printed.lock().unwrap_or_else(|error| error.into_inner());
        printed.unfinished = String::from_utf8_lossy(&line[line.len().saturating_sub(SHOWN_BYTES)..]).into_owned();
    }

    /// Hand progress and output on to the background task, and return what the
    /// command printed last.
    pub(super) async fn attach_task(&self, task_id: &str, output_file: &Path) -> String {
        // Only the first task counts; a command is promoted once.
        let _already_set = self.task_id.set(task_id.to_string());
        let pending = self.pending.lock().unwrap_or_else(|error| error.into_inner()).take();
        if let Some(update) = pending {
            apply_progress_update(task_id, update).await;
        }
        let mut printed = self.printed.lock().unwrap_or_else(|error| error.into_inner());
        let mut so_far = std::mem::take(&mut printed.recent);
        match std::fs::OpenOptions::new().append(true).open(output_file) {
            Ok(mut file) => match file.write_all(so_far.as_bytes()) {
                Ok(()) => printed.file = Some(file),
                Err(error) => crate::logging::warn(&format!("output of task {task_id} was not written: {error}")),
            },
            Err(error) => crate::logging::warn(&format!("output file of task {task_id} cannot be opened: {error}")),
        }
        so_far.push_str(&printed.unfinished);
        so_far
    }
}

/// The end of `so_far` for the result of a call whose command goes on.
///
/// `waits_for_keys` says that the command reads a terminal nobody can type into.
pub(super) fn so_far_note(so_far: String, waits_for_keys: bool) -> String {
    let printed = crate::message::printed_text(so_far);
    let lines: Vec<&str> = printed.lines().map(str::trim_end).collect();
    let shown = lines[lines.len().saturating_sub(SHOWN_LINES)..].join("\n");
    let from = shown.ceil_char_boundary(shown.len().saturating_sub(SHOWN_BYTES));
    let mut note = match shown[from..].trim_end() {
        "" => "\n\nIt has printed nothing so far.".to_string(),
        shown => format!("\n\nLast output so far:\n{shown}"),
    };
    if waits_for_keys {
        note.push_str(
            "\n\nIt waits for input that nobody can type. Cancel it with `wait` action=\"cancel\" and run a form that needs no answer.",
        );
    }
    note
}

/// Added to the result of a command that ended while a process it started, and
/// that still holds its output, goes on as task `task_id`.
pub(super) fn helper_note(task_id: &str, pipe_note: Option<&str>) -> String {
    let pipe_note = pipe_note.map_or_else(String::new, |note| format!("\n{note}"));
    format!(
        "{pipe_note}\n\n[The command ended. A process it started still runs, now as background task {task_id}: \
         `wait` action=\"output\" shows what it prints, action=\"cancel\" stops it.]"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_shows_the_end_of_long_output_and_names_a_silent_command() {
        assert!(so_far_note(String::new(), false).contains("printed nothing"));
        let many: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        let note = so_far_note(many, false);
        assert!(note.contains("\nline 71\n") && !note.contains("line 70\n"), "{note}");
        assert!(note.ends_with("line 100"), "{note}");
        let wide = so_far_note("한".repeat(5_000), true);
        assert!(wide.len() < SHOWN_BYTES + 300, "{}", wide.len());
        assert!(wide.contains("nobody can type"));
    }

    #[test]
    fn lines_before_the_task_exists_are_kept_within_a_bound() {
        let command = PromotedCommand::default();
        for n in 0..200_000 {
            command.print(&format!("line {n}"));
        }
        let printed = command.printed.lock().unwrap();
        assert!(printed.recent.len() <= 2 * RECENT_BYTES + 100);
        assert!(printed.recent.starts_with("line ") && printed.recent.ends_with("line 199999\n"));
    }
}
