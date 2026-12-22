use crate::{LOGGER, Logger, flush, info, warn};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The file of the one logger that this process has.
fn log_file() -> &'static PathBuf {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let folder = tempfile::tempdir().expect("a folder").keep();
        *LOGGER.lock().expect("the logger") = Logger::open_in(&folder);
        let mut files = std::fs::read_dir(&folder).expect("the folder").flatten();
        files.next().expect("the log file").path()
    })
}

/// The messages in the file that start with `mark`, in order.
fn messages(mark: &str) -> Vec<String> {
    let text = std::fs::read_to_string(log_file()).expect("the log");
    let messages = text
        .lines()
        .filter_map(|line| line.find(mark).map(|at| line[at..].to_owned()));
    messages.collect()
}

#[test]
fn a_warning_is_in_the_file_at_once_with_everything_before_it() {
    log_file();
    info("urgent 1");
    info("urgent 2");
    warn("urgent 3");
    assert_eq!(messages("urgent"), ["urgent 1", "urgent 2", "urgent 3"]);
}

#[test]
fn a_line_is_written_without_another_one() {
    log_file();
    // The second one comes after the thread of the first has ended.
    for (line, pause) in [("alone 1", 1500), ("alone 2", 0)] {
        info(line);
        let begun = Instant::now();
        while messages(line).is_empty() {
            assert!(begun.elapsed() < Duration::from_secs(20), "{line} was never written");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(pause));
    }
}

#[test]
fn threads_that_log_at_once_lose_nothing_and_keep_their_order() {
    log_file();
    // Together far more than what may be put aside.
    let padding = "x".repeat(100);
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let padding = &padding;
            scope.spawn(move || {
                for line in 0..500 {
                    info(&format!("busy{thread} {line} {padding}"));
                }
            });
        }
    });
    flush();
    for thread in 0..4 {
        let wanted: Vec<String> = (0..500).map(|line| format!("busy{thread} {line} {padding}")).collect();
        assert_eq!(messages(&format!("busy{thread} ")), wanted);
    }
}
