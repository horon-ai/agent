//! The log file, written beside the threads that log.
//!
//! A write to a file waits while another thread confirms something on the same
//! disk, and one step of a turn logs a dozen lines. So a line is put aside, and
//! a thread writes the lines of the last moments together. It ends when nothing
//! is logged, so an idle process has none.
//!
//! What tells of a failure does not wait for that thread: a warning or an error
//! is in the file when its caller goes on, after everything logged before it.
//! [`flush`] does the same for a process that is about to end.
//!
//! Locks are taken in one order, the logger and then the file. The thread that
//! writes holds only the file, so whoever logs meanwhile never waits for it.

use crate::{LOGGER, Logger, error_log};
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long the lines of one moment gather before they are written.
const GATHER: Duration = Duration::from_millis(10);

/// How long the thread stays without a line to write.
const LINGER: Duration = Duration::from_secs(1);

/// The bytes that may be put aside. A line that does not fit is written by the
/// thread that logs it, with all of them.
const CAPACITY: usize = 16 * 1024;

/// Signals the first line that is put aside.
static PUT_ASIDE: Condvar = Condvar::new();

/// Whether a line must be in the file when its caller goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Urgency {
    /// It is written within moments.
    Later,
    /// The caller waits until it is written.
    Now,
    /// The caller waits until it is written, but not for ever: a panic hook may
    /// run on the very thread that has the file.
    Bounded,
}

pub(crate) struct Output {
    file: Arc<Mutex<File>>,
    /// Lines the file does not have yet, in order.
    aside: String,
    /// The buffer the thread wrote last, kept so that none is made per write.
    spare: String,
    /// Whether a thread is there to write what is put aside.
    served: bool,
}

impl Output {
    pub(crate) fn new(file: File) -> Self {
        Self {
            file: Arc::new(Mutex::new(file)),
            aside: String::with_capacity(CAPACITY),
            spare: String::with_capacity(CAPACITY),
            served: false,
        }
    }

    pub(crate) fn push(&mut self, line: &str, urgency: Urgency) {
        if self.aside.len() + line.len() > CAPACITY {
            self.write_all(urgency);
        }
        let first = self.aside.is_empty();
        self.aside.push_str(line);
        if urgency != Urgency::Later || !self.serve() {
            self.write_all(urgency);
        } else if first {
            PUT_ASIDE.notify_one();
        }
    }

    /// Flush any buffered lines into the current file and switch to `file` for
    /// subsequent lines (used when a long-running daemon crosses midnight).
    pub(crate) fn replace_file(&mut self, file: File) {
        if !self.aside.is_empty() {
            self.write_all(Urgency::Now);
        }
        self.file = Arc::new(Mutex::new(file));
    }

    /// Write everything that was put aside. When [`Urgency::Bounded`] gives up,
    /// it stays there for whoever writes next.
    fn write_all(&mut self, urgency: Urgency) {
        let file = Arc::clone(&self.file);
        let mut file = match urgency {
            Urgency::Bounded => match crate::lock_within_bounds(&file) {
                Some(file) => file,
                None => return,
            },
            Urgency::Later | Urgency::Now => file.lock().unwrap_or_else(PoisonError::into_inner),
        };
        write(&mut file, &self.aside);
        self.aside.clear();
        self.aside.shrink_to(CAPACITY);
    }

    /// Make sure that a thread writes what is put aside.
    fn serve(&mut self) -> bool {
        if !self.served {
            self.served = std::thread::Builder::new()
                .name("horon-agent-log".to_owned())
                .spawn(write_until_quiet)
                .is_ok();
        }
        self.served
    }
}

fn write(file: &mut File, lines: &str) {
    if let Err(error) = file.write_all(lines.as_bytes()) {
        error_log::report(format_args!("horon-agent logger write failed: {error}"));
    }
}

fn logger() -> MutexGuard<'static, Option<Logger>> {
    LOGGER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Write what is put aside until nothing is for a while.
fn write_until_quiet() {
    loop {
        let (mut guard, _) = PUT_ASIDE
            .wait_timeout_while(logger(), LINGER, |logger| {
                logger.as_ref().is_some_and(|logger| logger.output.aside.is_empty())
            })
            .unwrap_or_else(PoisonError::into_inner);
        let Some(logger) = guard.as_mut() else {
            return;
        };
        if logger.output.aside.is_empty() {
            // Decided under the lock, so the next line starts another thread.
            logger.output.served = false;
            return;
        }
        drop(guard);
        std::thread::sleep(GATHER);
        write_aside();
    }
}

fn write_aside() {
    let mut guard = logger();
    let Some(logger) = guard.as_mut() else {
        return;
    };
    let output = &mut logger.output;
    let mut lines = std::mem::replace(&mut output.aside, std::mem::take(&mut output.spare));
    let file = Arc::clone(&output.file);
    // Taken before the logger is let go, so that no later line is written first.
    let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
    drop(guard);
    write(&mut file, &lines);
    drop(file);
    lines.clear();
    if let Some(logger) = self::logger().as_mut() {
        logger.output.spare = lines;
    }
}

/// Write every line logged so far, before the process ends or is replaced.
pub fn flush() {
    if let Some(logger) = logger().as_mut() {
        logger.output.write_all(Urgency::Now);
    }
}

/// End the process with every line in the file, which [`std::process::exit`]
/// alone does not wait for.
pub fn exit(code: i32) -> ! {
    flush();
    std::process::exit(code)
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
