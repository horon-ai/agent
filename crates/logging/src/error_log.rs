//! The errors-only copy of the log.
//!
//! Every line written at an error level (`ERROR`, `CRASH`, `PANIC`) also goes to
//! `<logs dir>/errors/horon-agent-errors-<YYYY-MM-DD>.log`, so the failures of a
//! day can be read without the rest of the log around them. The copy is the
//! main-log line with the source location that logged it, `[at <file>:<line>] `,
//! inserted right after the context prefix when that location is known. The
//! main-log line itself is never changed.
//!
//! The file is opened at the first error line of a day, never at startup, so a
//! process that logs no error creates nothing. The date is the local date of
//! the line, so a daemon that runs past midnight moves on to the next day's
//! file. Nothing here unwraps or slices unchecked: this code runs with the
//! logger lock held, and a panic there would poison it for every later line.

use horon_agent_time::Calendar;
use std::fs::File;
use std::io::Write as _;
use std::panic::Location;
use std::path::{Path, PathBuf};

/// The directory below the log directory that holds the error files.
pub(crate) const ERRORS_DIR: &str = "errors";

/// A copy buffer that grew past this is released instead of kept.
const MAX_KEPT_BYTES: usize = 8 * 1024;

/// Whether lines written at `level` are copied to the error log.
pub(crate) fn is_error_level(level: &str) -> bool {
    matches!(level, "ERROR" | "CRASH" | "PANIC")
}

/// Year, month and day of the file that is open.
type Day = (i32, u8, u8);

pub(crate) struct ErrorLog {
    dir: PathBuf,
    open: Option<(Day, File)>,
    /// The day whose file could not be opened, so the failure is reported once.
    failed: Option<Day>,
    /// The copy being written, kept between lines.
    line: String,
}

impl ErrorLog {
    /// An error log below `log_dir`. Nothing is created until the first line.
    pub(crate) fn new(log_dir: &Path) -> Self {
        Self {
            dir: log_dir.join(ERRORS_DIR),
            open: None,
            failed: None,
            line: String::new(),
        }
    }

    /// Copy one main-log `line`, written at `calendar`, whose message starts
    /// at byte `message_start`.
    ///
    /// A failure to open or write the file is reported on stderr and never
    /// reaches the caller, so the main log is written either way.
    pub(crate) fn append(
        &mut self,
        calendar: &Calendar,
        line: &str,
        message_start: usize,
        location: Option<&Location<'_>>,
    ) {
        let mut copy = std::mem::take(&mut self.line);
        copy.clear();
        let (prefix, message) = line.split_at_checked(message_start).unwrap_or((line, ""));
        copy.push_str(prefix);
        if let Some(location) = location {
            copy.push_str("[at ");
            copy.push_str(location.file());
            copy.push(':');
            crate::push_padded(&mut copy, location.line(), 1);
            copy.push_str("] ");
        }
        copy.push_str(message);

        if let Some(file) = self.file_for(calendar)
            && let Err(err) = file.write_all(copy.as_bytes())
        {
            report(format_args!("horon-agent error log write failed: {err}"));
        }
        if copy.capacity() <= MAX_KEPT_BYTES {
            self.line = copy;
        }
    }

    /// The file for the day of `calendar`, opened when the day changed.
    fn file_for(&mut self, calendar: &Calendar) -> Option<&mut File> {
        let day = (calendar.year, calendar.month, calendar.day);
        if !matches!(&self.open, Some((open_day, _)) if *open_day == day) {
            self.open = None;
            if self.failed == Some(day) {
                return None;
            }
            let path = self.dir.join(format!("horon-agent-errors-{}.log", calendar.date()));
            match horon_agent_storage::open_owner_only_append(&path) {
                Ok(file) => self.open = Some((day, file)),
                Err(err) => {
                    self.failed = Some(day);
                    report(format_args!(
                        "horon-agent error log unavailable at {}: {err}",
                        path.display()
                    ));
                    return None;
                }
            }
        }
        self.open.as_mut().map(|(_, file)| file)
    }
}

/// Tell stderr that a log write failed. `eprintln!` would panic when stderr
/// itself cannot be written, and this runs under the logger lock, sometimes
/// inside a panic hook.
pub(crate) fn report(message: std::fmt::Arguments<'_>) {
    if writeln!(std::io::stderr(), "{message}").is_err() {
        // stderr is gone as well, so there is nowhere left to say it.
    }
}
