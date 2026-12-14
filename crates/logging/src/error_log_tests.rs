//! The errors-only log: which lines reach it, where they go, and what they say.

use super::error_log::ErrorLog;
use super::*;
use horon_agent_platform_api::log::PlatformLogLevel;
use std::time::{SystemTime, UNIX_EPOCH};

/// A directory under the system temp dir, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("horon-agent-error-log-{label}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).expect("create the temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The files directly inside `dir` whose names start with `prefix`.
fn files_named(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(prefix))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// The text of the one error log in `<log_dir>/errors/`.
fn only_error_log(log_dir: &Path) -> String {
    let files = files_named(&log_dir.join("errors"), "horon-agent-errors-");
    assert_eq!(files.len(), 1, "expected exactly one error log, got {files:?}");
    let name = files[0].file_name().and_then(|name| name.to_str()).unwrap_or("");
    assert!(name.ends_with(".log"), "the error log is a .log file: {name}");
    fs::read_to_string(&files[0]).expect("read the error log")
}

/// The text of the one main log in `log_dir`.
fn only_main_log(log_dir: &Path) -> String {
    let files = files_named(log_dir, "horon-agent-");
    assert_eq!(files.len(), 1, "expected exactly one main log, got {files:?}");
    fs::read_to_string(&files[0]).expect("read the main log")
}

fn at(location: &Location<'_>) -> String {
    format!("[at {}:{}] ", location.file(), location.line())
}

#[test]
fn only_error_lines_reach_the_error_log() {
    let dir = TempDir::new("levels");
    let mut logger = Logger::open_in(&dir.0).expect("open the logger");

    for level in ["INFO", "WARN", "DEBUG", "AUTH", "TOOL"] {
        logger.write(level, &format!("{level} line"));
    }
    let location = Location::caller();
    logger.write_with("ERROR", "error line", Some(location), push_context_prefix);
    logger.write("CRASH", "crash line");
    logger.write("PANIC", "panic line");

    let errors = only_error_log(&dir.0);
    let lines: Vec<&str> = errors.lines().collect();
    assert_eq!(lines.len(), 3, "only the three error lines are copied: {errors}");
    assert!(lines[0].contains("] [ERROR] "), "{}", lines[0]);
    assert!(
        lines[0].ends_with(&format!("{}error line", at(location))),
        "the error line names its call site: {}",
        lines[0]
    );
    assert!(
        lines[1].contains("] [CRASH] ") && lines[1].ends_with("] crash line"),
        "{}",
        lines[1]
    );
    assert!(
        lines[2].contains("] [PANIC] ") && lines[2].ends_with("] panic line"),
        "{}",
        lines[2]
    );

    let main = only_main_log(&dir.0);
    assert_eq!(main.lines().count(), 8, "the main log keeps every line: {main}");
    assert!(!main.contains("[at "), "the main log lines stay as they were: {main}");
    let main_error = main
        .lines()
        .find(|line| line.ends_with("error line"))
        .expect("the main log has the error line");
    assert_eq!(
        lines[0].replacen(&at(location), "", 1),
        main_error,
        "the copy is the main-log line plus the call site"
    );
}

#[test]
fn no_error_log_until_the_first_error() {
    let dir = TempDir::new("lazy");
    let mut logger = Logger::open_in(&dir.0).expect("open the logger");
    logger.write("INFO", "starting");
    logger.write("WARN", "something odd");
    assert!(
        !dir.0.join("errors").exists(),
        "a process that logs no error creates no error log"
    );

    logger.write_with("ERROR", "first failure", None, push_context_prefix);
    assert!(only_error_log(&dir.0).ends_with("] first failure\n"));
}

#[test]
fn each_day_gets_its_own_error_log() {
    let dir = TempDir::new("days");
    let mut errors = ErrorLog::new(&dir.0);
    let day = |day| Calendar {
        year: 2026,
        month: 12,
        day,
        hour: 23,
        minute: 59,
        second: 59,
        nanosecond: 0,
    };
    let prefix = "[t] [ERROR] ";
    errors.append(&day(14), "[t] [ERROR] late\n", prefix.len(), None);
    errors.append(&day(15), "[t] [ERROR] early\n", prefix.len(), None);
    errors.append(&day(15), "[t] [ERROR] again\n", prefix.len(), None);

    let read = |name: &str| fs::read_to_string(dir.0.join("errors").join(name)).expect("read a day's error log");
    assert_eq!(read("horon-agent-errors-2026-12-14.log"), "[t] [ERROR] late\n");
    assert_eq!(
        read("horon-agent-errors-2026-12-15.log"),
        "[t] [ERROR] early\n[t] [ERROR] again\n"
    );
}

#[test]
fn an_unwritable_error_log_leaves_the_main_log_intact() {
    let dir = TempDir::new("blocked");
    // A file where the errors directory belongs makes the error log unopenable.
    fs::write(dir.0.join("errors"), b"not a directory").expect("block the errors dir");
    let mut logger = Logger::open_in(&dir.0).expect("open the logger");

    logger.write_with("ERROR", "first failure", None, push_context_prefix);
    logger.write_with("ERROR", "second failure", None, push_context_prefix);

    let main = only_main_log(&dir.0);
    assert!(main.contains("] first failure\n"), "{main}");
    assert!(main.contains("] second failure\n"), "{main}");
    assert_eq!(
        fs::read(dir.0.join("errors")).expect("the blocking file is still there"),
        b"not a directory"
    );
}

/// The public calls go through the process-wide logger, whose file is fixed
/// when it initialises, so they are checked in a child of this test binary
/// whose `HORON_HOME` is a fresh directory.
#[test]
fn public_error_calls_record_their_call_site() {
    const CHILD: &str = "error_log_tests::public_error_calls_record_their_call_site_child";
    let home = TempDir::new("home");
    let output = std::process::Command::new(std::env::current_exe().expect("the test binary path"))
        .args(["--exact", CHILD, "--ignored", "--nocapture"])
        .env("HORON_HOME", &home.0)
        .output()
        .expect("spawn the isolated child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the isolated child must pass, got {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains("1 passed"),
        "the child must run exactly one test; a name mismatch reports zero tests\n{stdout}"
    );
}

#[test]
#[ignore = "spawned by public_error_calls_record_their_call_site so the process-global logger is fresh"]
fn public_error_calls_record_their_call_site_child() {
    let home = PathBuf::from(std::env::var_os("HORON_HOME").expect("the parent sets HORON_HOME"));
    let log_dir = horon_agent_storage::logs_dir().expect("the logs dir resolves");
    assert!(
        log_dir.starts_with(&home),
        "logs must stay in the sandbox: {}",
        log_dir.display()
    );
    init();

    info("info marker 5c1f");
    warn("warn marker 5c1f");
    let error_line = line!() + 1;
    error("error marker 5c1f");
    let event_line = line!() + 1;
    event_error("ERROR_LOG_MARKER", [("detail", "marker")]);
    let level_line = line!() + 1;
    event(LogLevel::Error, "LEVEL_MARKER", [("detail", "marker")]);
    let every = Duration::from_secs(60);
    let limited_line = line!() + 1;
    event_rate_limited(
        LogLevel::Error,
        "error-log-test",
        every,
        "LIMITED_MARKER",
        [("detail", "marker")],
    );
    let crash_line = line!() + 1;
    crash("crash marker 5c1f", "test");
    platform_log_sink(PlatformLogLevel::Error, "platform marker 2e8b");
    panic_report("panic marker 5c1f");

    let errors = only_error_log(&log_dir);
    let line_with = |needle: &str| {
        errors
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no error log line with {needle:?} in\n{errors}"))
    };
    assert!(
        line_with("error marker 5c1f").ends_with(&format!("[at {}:{error_line}] error marker 5c1f", file!())),
        "{errors}"
    );
    assert!(
        line_with("ERROR_LOG_MARKER").contains(&format!(
            "[at {}:{event_line}] EVENT event=ERROR_LOG_MARKER detail=marker",
            file!()
        )),
        "{errors}"
    );
    for (needle, at_line) in [
        ("LEVEL_MARKER", level_line),
        ("LIMITED_MARKER", limited_line),
        ("crash marker 5c1f", crash_line),
    ] {
        assert!(
            line_with(needle).contains(&format!("[at {}:{at_line}] ", file!())),
            "{needle} names its call site: {errors}"
        );
    }
    let platform = line_with("platform marker 2e8b");
    assert!(
        platform.contains("] [ERROR] ") && !platform.contains("[at "),
        "{platform}"
    );
    let panic_line = line_with("panic marker 5c1f");
    assert!(
        panic_line.contains("] [PANIC] ") && !panic_line.contains("[at "),
        "{panic_line}"
    );
    assert!(
        !errors.contains("info marker") && !errors.contains("warn marker"),
        "{errors}"
    );
    assert_eq!(errors.lines().count(), 7, "{errors}");

    let main = only_main_log(&log_dir);
    for marker in [
        "info marker 5c1f",
        "warn marker 5c1f",
        "error marker 5c1f",
        "ERROR_LOG_MARKER",
        "platform marker 2e8b",
        "panic marker 5c1f",
    ] {
        assert!(main.contains(marker), "the main log keeps {marker:?}: {main}");
    }
    assert!(!main.contains("[at "), "{main}");
}
