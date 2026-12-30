//! Logging infrastructure for horon-agent
//!
//! Logs to ~/.horon/logs/ with automatic rotation, and copies every error line
//! to ~/.horon/logs/errors/ (see [`error_log`]).
//!
//! Supports thread-local context for server, session, provider, and model info.

mod error_log;
mod event_buffer;
mod output;
pub mod watchdog;

use horon_agent_time::{Calendar, Timestamp};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Display;
use std::fs;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use error_log::{ErrorLog, is_error_level};
use output::{Output, Urgency};
pub use output::{exit, flush};

static LOGGER: Mutex<Option<Logger>> = Mutex::new(None);
static CLEANUP_STARTED: AtomicBool = AtomicBool::new(false);
static TASK_LOG_CONTEXTS: OnceLock<Mutex<HashMap<tokio::task::Id, TaskLogContext>>> = OnceLock::new();
static RATE_LIMITS: OnceLock<Mutex<HashMap<String, RateLimitState>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Debug,
}

impl LogLevel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::Debug => "DEBUG",
        }
    }

    fn is_enabled(self) -> bool {
        !matches!(self, Self::Debug) || std::env::var("HORON_AGENT_TRACE").is_ok()
    }
}

#[derive(Clone, Copy, Debug)]
struct RateLimitState {
    last_emit: Instant,
    suppressed: u64,
}

/// Thread-local logging context
#[derive(Default, Clone)]
pub struct LogContext {
    pub server: Option<String>,
    pub session: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
}

thread_local! {
    static LOG_CONTEXT: RefCell<LogContext> = RefCell::new(LogContext::default());
}

/// Update just the session in the current context
pub fn set_session(session: &str) {
    if with_task_context_mut(|ctx| {
        ctx.session = Some(session.to_string());
    }) {
        return;
    }

    LOG_CONTEXT.with(|c| {
        c.borrow_mut().session = Some(session.to_string());
    });
}

/// Update just the server in the current context
pub fn set_server(server: &str) {
    if with_task_context_mut(|ctx| {
        ctx.server = Some(server.to_string());
    }) {
        return;
    }

    LOG_CONTEXT.with(|c| {
        c.borrow_mut().server = Some(server.to_string());
    });
}

/// Update provider and model in the current context
pub fn set_provider_info(provider: &str, model: &str) {
    if with_task_context_mut(|ctx| {
        ctx.provider = Some(provider.to_string());
        ctx.model = Some(model.to_string());
    }) {
        return;
    }

    LOG_CONTEXT.with(|c| {
        let mut ctx = c.borrow_mut();
        ctx.provider = Some(provider.to_string());
        ctx.model = Some(model.to_string());
    });
}

/// Append the current context as a line prefix: the task's context when the
/// running task has one, the thread's otherwise.
fn push_context_prefix(line: &mut String) {
    if let Some(task_id) = tokio::task::try_id()
        && let Some(store) = TASK_LOG_CONTEXTS.get()
        && let Ok(mut contexts) = store.lock()
        && let Some(entry) = contexts.get_mut(&task_id)
    {
        entry.last_used = Instant::now();
        push_context_prefix_for(line, &entry.context);
        return;
    }

    LOG_CONTEXT.with(|c| push_context_prefix_for(line, &c.borrow()));
}

/// [`push_context_prefix`] for a panic hook, where the panicking thread may
/// already hold the task-context lock or the thread context's borrow. Both are
/// only tried, and the prefix is left out when either is busy.
fn try_push_context_prefix(line: &mut String) {
    if let Some(task_id) = tokio::task::try_id()
        && let Some(store) = TASK_LOG_CONTEXTS.get()
    {
        let Ok(contexts) = store.try_lock() else {
            return;
        };
        if let Some(entry) = contexts.get(&task_id) {
            push_context_prefix_for(line, &entry.context);
            return;
        }
    }

    let pushed = LOG_CONTEXT.try_with(|c| {
        if let Ok(context) = c.try_borrow() {
            push_context_prefix_for(line, &context);
        }
    });
    if pushed.is_err() {
        // The thread is shutting down and its context is gone: no prefix.
    }
}

fn with_task_context_mut(update: impl FnOnce(&mut LogContext)) -> bool {
    let Some(task_id) = tokio::task::try_id() else {
        return false;
    };

    let store = TASK_LOG_CONTEXTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut contexts) = store.lock() {
        if contexts.len() >= MAX_TASK_LOG_CONTEXTS && !contexts.contains_key(&task_id) {
            evict_stale_task_contexts(&mut contexts);
        }
        let entry = contexts.entry(task_id).or_insert_with(|| TaskLogContext {
            context: LogContext::default(),
            last_used: Instant::now(),
        });
        entry.last_used = Instant::now();
        update(&mut entry.context);
        true
    } else {
        false
    }
}

/// Per-task log contexts are keyed by tokio task id. Task ids are never
/// reused and nothing observes task exit, so every finished turn task used to
/// leave its context behind for the server's lifetime. Bound the map and drop
/// the least recently used half when it fills.
const MAX_TASK_LOG_CONTEXTS: usize = 1024;

struct TaskLogContext {
    context: LogContext,
    last_used: Instant,
}

fn evict_stale_task_contexts<K>(contexts: &mut HashMap<K, TaskLogContext>) {
    let mut ages: Vec<Instant> = contexts.values().map(|entry| entry.last_used).collect();
    ages.sort_unstable();
    let cutoff = ages[ages.len() / 2];
    contexts.retain(|_, entry| entry.last_used > cutoff);
}

/// Remove the per-task log context for the current Tokio task, if any.
pub fn clear_task_context() {
    let Some(task_id) = tokio::task::try_id() else {
        return;
    };
    let Some(store) = TASK_LOG_CONTEXTS.get() else {
        return;
    };
    if let Ok(mut contexts) = store.lock() {
        contexts.remove(&task_id);
    }
}

fn task_context_snapshot() -> Option<LogContext> {
    let task_id = tokio::task::try_id()?;
    let store = TASK_LOG_CONTEXTS.get()?;
    let mut contexts = store.lock().ok()?;
    let entry = contexts.get_mut(&task_id)?;
    entry.last_used = Instant::now();
    Some(entry.context.clone())
}

/// Snapshot the current logging context for diagnostics that need stable,
/// session-scoped in-memory keys in addition to the rendered log prefix.
pub fn current_context_snapshot() -> LogContext {
    task_context_snapshot().unwrap_or_else(|| LOG_CONTEXT.with(|c| c.borrow().clone()))
}

fn push_context_prefix_for(line: &mut String, ctx: &LogContext) {
    let start = line.len();
    let mut push_part = |label: &str, value: &str| {
        line.push(if line.len() == start { '[' } else { '|' });
        line.push_str(label);
        line.push_str(value);
    };

    if let Some(ref server) = ctx.server {
        push_part("srv:", server);
    }
    if let Some(ref session) = ctx.session {
        // Truncate session name if too long
        let short = if session.len() > 20 { &session[..20] } else { session };
        push_part("ses:", short);
    }
    if let Some(ref provider) = ctx.provider {
        push_part("prv:", provider);
    }
    if let Some(ref model) = ctx.model {
        // Just use first part of model name
        let short = model.split('-').next().unwrap_or(model);
        push_part("mod:", short);
    }

    if line.len() != start {
        line.push_str("] ");
    }
}

/// Append `value` in decimal, zero-padded to `width` digits.
///
/// A value with more digits than `width` keeps all of them.
fn push_padded(line: &mut String, value: u32, width: u32) {
    let mut digits = [0_u8; 10];
    let mut start = digits.len();
    let mut rest = value;
    loop {
        start -= 1;
        digits[start] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    while digits.len() - start < width as usize {
        start -= 1;
        digits[start] = b'0';
    }
    for digit in &digits[start..] {
        line.push(char::from(*digit));
    }
}

/// Append `year` the way the log format has always printed it: four digits
/// zero-padded inside `0..=9999`, and a mandatory sign plus four digits
/// otherwise.
fn push_padded_year(line: &mut String, year: i32) {
    if (0..10_000).contains(&year) {
        push_padded(line, year as u32, 4);
        return;
    }
    line.push(if year < 0 { '-' } else { '+' });
    push_padded(line, year.unsigned_abs(), 4);
}

/// Append `calendar` in the local log form `YYYY-MM-DD HH:MM:SS.mmm`.
///
/// Written by hand because the `time` formatter renders into a `String` it has
/// to build on every line, while the logger keeps this `String` across writes.
///
/// [`Calendar`] is the one decomposition of the instant: it already carries a
/// leap second as `:60` on its own date, so the seconds field is printed as
/// stored instead of adding the leaping nanosecond back here.
fn push_timestamp(line: &mut String, calendar: &Calendar) {
    push_padded_year(line, calendar.year);
    line.push('-');
    push_padded(line, u32::from(calendar.month), 2);
    line.push('-');
    push_padded(line, u32::from(calendar.day), 2);
    line.push(' ');
    push_padded(line, u32::from(calendar.hour), 2);
    line.push(':');
    push_padded(line, u32::from(calendar.minute), 2);
    line.push(':');
    push_padded(line, u32::from(calendar.second), 2);
    line.push('.');
    push_padded(line, calendar.nanosecond / 1_000_000, 3);
}

/// The date stamp (`YYYY-MM-DD`) of the log file for this moment.
///
/// `Calendar::date` is the same ISO 8601 text the previous formatter produced,
/// including the sign on a year outside `0..=9999`.
fn log_date_stamp(now: Timestamp) -> Option<String> {
    Some(now.calendar_local().0.date())
}

type LogDay = (i32, u8, u8);

pub struct Logger {
    dir: PathBuf,
    open_day: LogDay,
    failed_day: Option<LogDay>,
    output: Output,
    /// The line being written, kept between writes.
    line: String,
    /// The errors-only copy, opened at the first error line of a day.
    errors: ErrorLog,
}

fn log_dir() -> Option<PathBuf> {
    horon_agent_storage::logs_dir().ok()
}

impl Logger {
    fn new() -> Option<Self> {
        Self::open_in(&log_dir()?)
    }

    /// Open today's log file in `log_dir`. The error log below it is opened
    /// only when the first error line arrives.
    fn open_in(log_dir: &Path) -> Option<Self> {
        Self::open_in_at(log_dir, Timestamp::now())
    }

    fn open_in_at(log_dir: &Path, now: Timestamp) -> Option<Self> {
        horon_agent_storage::ensure_dir(log_dir).ok()?;

        // Use date-based log file
        let calendar = now.calendar_local().0;
        let path = log_dir.join(format!("horon-agent-{}.log", calendar.date()));

        let file = horon_agent_storage::open_owner_only_append(&path).ok()?;

        Some(Self {
            dir: log_dir.to_path_buf(),
            open_day: (calendar.year, calendar.month, calendar.day),
            failed_day: None,
            output: Output::new(file),
            line: String::new(),
            errors: ErrorLog::new(log_dir),
        })
    }

    fn rotate_if_day_changed(&mut self, calendar: &Calendar) {
        let day = (calendar.year, calendar.month, calendar.day);
        if day == self.open_day || self.failed_day == Some(day) {
            return;
        }
        let path = self.dir.join(format!("horon-agent-{}.log", calendar.date()));
        match horon_agent_storage::open_owner_only_append(&path) {
            Ok(file) => {
                self.output.replace_file(file);
                self.open_day = day;
                self.failed_day = None;
            }
            Err(err) => {
                self.failed_day = Some(day);
                error_log::report(format_args!(
                    "horon-agent log rotation unavailable at {}: {err}",
                    path.display()
                ));
            }
        }
    }

    fn write(&mut self, level: &str, message: &str) {
        let urgency = match level {
            "INFO" | "DEBUG" | "TOOL" => Urgency::Later,
            _ => Urgency::Now,
        };
        self.write_with((level, urgency), message, None, push_context_prefix);
    }

    /// Write one line. An error-level line is also copied to the error log,
    /// with `location`, the code that logged it, when that is known.
    fn write_with(
        &mut self,
        (level, urgency): (&str, Urgency),
        message: &str,
        location: Option<&Location<'_>>,
        context_prefix: fn(&mut String),
    ) {
        let calendar = Timestamp::now().calendar_local().0;
        self.write_with_calendar(&calendar, (level, urgency), message, location, context_prefix);
    }

    fn write_with_calendar(
        &mut self,
        calendar: &Calendar,
        (level, urgency): (&str, Urgency),
        message: &str,
        location: Option<&Location<'_>>,
        context_prefix: fn(&mut String),
    ) {
        self.rotate_if_day_changed(calendar);
        let mut line = std::mem::take(&mut self.line);
        line.clear();
        line.push('[');
        push_timestamp(&mut line, calendar);
        line.push_str("] [");
        line.push_str(level);
        line.push_str("] ");
        context_prefix(&mut line);
        let message_start = line.len();
        line.push_str(message);
        line.push('\n');
        self.output.push(&line, urgency);
        if is_error_level(level) {
            self.errors.append(calendar, &line, message_start, location);
        }
        if line.capacity() <= event_buffer::MAX_KEPT_BYTES {
            self.line = line;
        }
    }
}

/// Route platform-adapter reports into this crate's log file.
///
/// The adapters sit below this crate (which depends on the application
/// foundation, and the foundation depends on the adapters), so they cannot call
/// it directly. They report through `horon_agent_platform_api::log` instead,
/// and this sink puts those messages in the same file at the same levels.
fn platform_log_sink(level: horon_agent_platform_api::log::PlatformLogLevel, message: &str) {
    use horon_agent_platform_api::log::PlatformLogLevel;

    match level {
        // The sink's own line would be the location, which tells the reader
        // nothing, so platform errors are copied without one.
        PlatformLogLevel::Error => write_level(LogLevel::Error, message, None),
        PlatformLogLevel::Warn => warn(message),
        PlatformLogLevel::Info => info(message),
        PlatformLogLevel::Debug => debug(message),
    }
}

/// Initialize the logger (call once at startup)
pub fn init() {
    let mut guard = match LOGGER.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.is_none() {
        *guard = Logger::new();
    }
    drop(guard);

    horon_agent_platform_api::log::set_log_sink(platform_log_sink, flush);

    // Prune stale daily log files once per process, off the startup path so
    // disk I/O never blocks launch. cleanup_old_logs is scoped to our own
    // `horon-agent-*.log` files, so it is safe to run unconditionally.
    // Detect silent hangs in long sessions: without this a freeze leaves the
    // log simply stopping, with no phase or thread-state evidence.
    watchdog::start();

    if !CLEANUP_STARTED.swap(true, Ordering::SeqCst) {
        std::thread::Builder::new()
            .name("horon-agent-log-cleanup".to_string())
            .spawn(cleanup_old_logs)
            .ok();
    }
}

/// Log an info message
#[expect(
    clippy::collapsible_if,
    reason = "Logger lock + optional logger branching is intentionally straightforward"
)]
pub fn info(message: &str) {
    if let Ok(mut guard) = LOGGER.lock() {
        if let Some(logger) = guard.as_mut() {
            logger.write("INFO", message);
        }
    }
}

/// Log an error message. The error log copy names the caller as `[at file:line]`.
#[track_caller]
pub fn error(message: &str) {
    write_level(LogLevel::Error, message, Some(Location::caller()));
}

/// How often [`panic_report`] tries a lock before giving up.
const PANIC_LOCK_ATTEMPTS: u32 = 50;
/// The pause between two of those tries.
const PANIC_LOCK_RETRY: Duration = Duration::from_millis(2);

/// Record a panic as one `PANIC` line in the log and in the error log.
///
/// This runs inside a panic hook, where the panicking thread may already hold
/// the logger lock, the task-context lock or the thread context's borrow, so
/// nothing here waits without bound: each lock is tried at most
/// [`PANIC_LOCK_ATTEMPTS`] times, [`PANIC_LOCK_RETRY`] apart, and the context
/// prefix is left out when its lock or borrow is busy. A poisoned logger lock
/// is taken over, since the line is still worth writing. The message should
/// carry the panic location itself, so no `[at file:line]` is added.
pub fn panic_report(message: &str) {
    if let Some(mut guard) = lock_within_bounds(&LOGGER)
        && let Some(logger) = guard.as_mut()
    {
        logger.write_with(("PANIC", Urgency::Bounded), message, None, try_push_context_prefix);
    }
}

/// Take a lock from a panic hook: also a poisoned one, and not for ever.
fn lock_within_bounds<T>(lock: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    for _ in 0..PANIC_LOCK_ATTEMPTS {
        match lock.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(PANIC_LOCK_RETRY),
        }
    }
    None
}

/// Log a warning message
#[expect(
    clippy::collapsible_if,
    reason = "Logger lock + optional logger branching is intentionally straightforward"
)]
pub fn warn(message: &str) {
    if let Ok(mut guard) = LOGGER.lock() {
        if let Some(logger) = guard.as_mut() {
            logger.write("WARN", message);
        }
    }
}

/// Truncate a value for inclusion in a log line, appending an ellipsis marker
/// with the original length when cut. Char-boundary safe. Use this for
/// payload-bearing values (event debug dumps, request bodies) so a routine
/// warning cannot flood the log with a multi-kilobyte line.
pub fn truncate_for_log(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let truncated: String = value.chars().take(max_chars).collect();
    format!("{}… [{} chars total]", truncated, value.chars().count())
}

/// Log a debug message (only if HORON_AGENT_TRACE is set)
#[expect(
    clippy::collapsible_if,
    reason = "Debug logging keeps env gating and logger access explicit"
)]
pub fn debug(message: &str) {
    if std::env::var("HORON_AGENT_TRACE").is_ok() {
        if let Ok(mut guard) = LOGGER.lock() {
            if let Some(logger) = guard.as_mut() {
                logger.write("DEBUG", message);
            }
        }
    }
}

pub fn event_info<K, V, I>(event_name: &str, fields: I)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    event(LogLevel::Info, event_name, fields);
}

pub fn event_warn<K, V, I>(event_name: &str, fields: I)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    event(LogLevel::Warn, event_name, fields);
}

#[track_caller]
pub fn event_error<K, V, I>(event_name: &str, fields: I)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    event(LogLevel::Error, event_name, fields);
}

pub fn event_debug<K, V, I>(event_name: &str, fields: I)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    event(LogLevel::Debug, event_name, fields);
}

/// Log a structured event. At an error level the error log copy names the
/// caller as `[at file:line]`.
#[track_caller]
pub fn event<K, V, I>(level: LogLevel, event: &str, fields: I)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    if !level.is_enabled() {
        return;
    }
    write_event(level, event, fields, Location::caller());
}

#[track_caller]
pub fn event_rate_limited<K, V, I>(level: LogLevel, rate_key: &str, min_interval: Duration, event: &str, fields: I)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    if !level.is_enabled() {
        return;
    }

    let now = Instant::now();
    let store = RATE_LIMITS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut suppressed = 0;
    let should_emit = match store.lock() {
        Ok(mut guard) => match guard.get_mut(rate_key) {
            Some(state) if now.duration_since(state.last_emit) < min_interval => {
                state.suppressed = state.suppressed.saturating_add(1);
                false
            }
            Some(state) => {
                suppressed = state.suppressed;
                state.suppressed = 0;
                state.last_emit = now;
                true
            }
            None => {
                guard.insert(
                    rate_key.to_string(),
                    RateLimitState {
                        last_emit: now,
                        suppressed: 0,
                    },
                );
                true
            }
        },
        Err(_) => true,
    };

    if !should_emit {
        return;
    }

    let mut fields: Vec<(String, String)> = fields
        .into_iter()
        .map(|(key, value)| (key.as_ref().to_string(), value.to_string()))
        .collect();
    if suppressed > 0 {
        fields.push(("suppressed".to_string(), suppressed.to_string()));
    }
    write_event(level, event, fields, Location::caller());
}

/// Write one line at `level`; `location` is the code that logged it, kept for
/// the error log copy of an error-level line.
fn write_level(level: LogLevel, message: &str, location: Option<&Location<'_>>) {
    if let Ok(mut guard) = LOGGER.lock()
        && let Some(logger) = guard.as_mut()
    {
        let urgency = match level {
            LogLevel::Info | LogLevel::Debug => Urgency::Later,
            LogLevel::Warn | LogLevel::Error => Urgency::Now,
        };
        logger.write_with((level.as_str(), urgency), message, location, push_context_prefix);
    }
}

/// Assemble one structured line in this thread's kept buffers and write it.
fn write_event<K, V, I>(level: LogLevel, event: &str, fields: I, location: &Location<'_>)
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    event_buffer::with_event_buffers(|buffers| {
        buffers.compose(structured_json_enabled(), event, fields);
        write_level(level, buffers.message(), Some(location));
    });
}

/// The line [`write_event`] would write, as JSON or as `key=value` text.
#[cfg(test)]
fn format_structured_event_as<K, V, I>(json: bool, event: &str, fields: I) -> String
where
    K: AsRef<str>,
    V: Display,
    I: IntoIterator<Item = (K, V)>,
{
    event_buffer::with_event_buffers(|buffers| {
        buffers.compose(json, event, fields);
        buffers.take_message()
    })
}

fn structured_json_enabled() -> bool {
    matches!(
        std::env::var("HORON_AGENT_LOG_JSON").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

fn sanitize_log_key(key: &str) -> Cow<'_, str> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.';
    if !key.is_empty() && key.len() <= MAX_LOG_KEY_BYTES && key.chars().all(allowed) {
        return Cow::Borrowed(key);
    }
    let sanitized: String = key.chars().map(|c| if allowed(c) { c } else { '_' }).collect();
    Cow::Owned(if sanitized.is_empty() {
        "field".to_string()
    } else {
        truncate(&sanitized, MAX_LOG_KEY_BYTES)
    })
}

/// Append a value, JSON-quoted when it is empty or holds whitespace, `=` or a
/// quote.
fn push_log_field_value(line: &mut String, value: &str) {
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c == '=' || c == '"' || c == '\'')
    {
        line.push_str(&serde_json::to_string(value).unwrap_or_else(|_| "\"<unserializable>\"".to_string()));
    } else {
        line.push_str(value);
    }
}

/// Log a structured auth event with conservative redaction.
///
/// Callers should pass only non-secret metadata. This function still redacts any
/// field whose key looks credential-like so accidental tokens/keys do not land in
/// logs.
pub fn auth_event(event: &str, provider: &str, fields: &[(&str, &str)]) {
    let mut parts = vec![
        format!("event={}", sanitize_log_value(event)),
        format!("provider={}", sanitize_log_value(provider)),
    ];
    for (key, value) in fields {
        parts.push(format!("{}={}", sanitize_log_value(key), redact_auth_field(key, value)));
    }
    let msg = format!("AUTH {}", parts.join(" "));
    if let Ok(mut guard) = LOGGER.lock()
        && let Some(logger) = guard.as_mut()
    {
        logger.write("AUTH", &msg);
    }
}

/// Log a tool call
#[expect(
    clippy::collapsible_if,
    reason = "Logger lock + optional logger branching is intentionally straightforward"
)]
pub fn tool_call(name: &str, input: &str, output: &str) {
    let msg = format!(
        "TOOL[{}] input={} output={}",
        name,
        truncate(input, 200),
        truncate(output, 500)
    );
    if let Ok(mut guard) = LOGGER.lock() {
        if let Some(logger) = guard.as_mut() {
            logger.write("TOOL", &msg);
        }
    }
}

/// Log a crash/panic for auto-debug. The error log copy names the caller as
/// `[at file:line]`.
#[track_caller]
pub fn crash(error: &str, context: &str) {
    let msg = format!("CRASH: {} | Context: {}", error, context);
    let location = Location::caller();
    if let Ok(mut guard) = LOGGER.lock()
        && let Some(logger) = guard.as_mut()
    {
        logger.write_with(("CRASH", Urgency::Now), &msg, Some(location), push_context_prefix);
    }
}

/// Get the session ID from the current logging context (thread-local or task-local).
pub fn current_session() -> Option<String> {
    if let Some(ctx) = task_context_snapshot() {
        return ctx.session;
    }
    LOG_CONTEXT.with(|c| c.borrow().session.clone())
}

/// Get path to today's log file
pub fn log_path() -> Option<PathBuf> {
    let log_dir = log_dir()?;
    let date = log_date_stamp(Timestamp::now())?;
    Some(log_dir.join(format!("horon-agent-{}.log", date)))
}

/// Remove daily `horon-agent-*.log` / `horon-agent-desktop-*.log` files older
/// than 7 days, in the log directory and in its `errors/` directory.
///
/// Scoped deliberately to the date-stamped log files this logger produces. The
/// log directory also holds non-log data (e.g. `memory/`, `memory-events-*.jsonl`)
/// that must NOT be touched here, so we never blanket-delete by mtime.
pub fn cleanup_old_logs() {
    if let Some(log_dir) = log_dir() {
        cleanup_old_logs_in(&log_dir, Timestamp::now());
    }
}

/// Core of [`cleanup_old_logs`], parameterized on the directory and "now" so it
/// can be unit-tested without touching the real log directory or process env.
fn cleanup_old_logs_in(log_dir: &Path, now: Timestamp) {
    let cutoff = now - horon_agent_time::Duration::days(7);
    prune_dated_logs(log_dir, cutoff);
    prune_dated_logs(&log_dir.join(error_log::ERRORS_DIR), cutoff);
}

/// Remove this logger's date-stamped files in `dir` last modified before
/// `cutoff`. Directories and every other file are left alone.
fn prune_dated_logs(dir: &Path, cutoff: Timestamp) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // Only consider our own date-stamped log files.
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let is_horon_agent_log =
            (name.starts_with("horon-agent-") || name.starts_with("horon-agent-desktop-")) && name.ends_with(".log");
        if !is_horon_agent_log {
            continue;
        }

        if let Ok(metadata) = entry.metadata()
            && metadata.is_file()
            && let Ok(modified) = metadata.modified()
        {
            let modified = Timestamp::from(modified);
            if modified < cutoff
                && let Err(err) = fs::remove_file(entry.path())
            {
                eprintln!("horon-agent logger cleanup failed: {err}");
            }
        }
    }
}

fn truncate(s: &str, max_len: usize) -> String {
    if s.len() > max_len {
        format!("{}...", horon_agent_core::util::truncate_str(s, max_len))
    } else {
        s.to_string()
    }
}

/// Whether a field name looks credential-like, compared without regard to
/// ASCII case.
fn is_credential_key(key: &str) -> bool {
    const MARKERS: [&str; 10] = [
        "token",
        "secret",
        "key",
        "credential",
        "callback",
        "authorization",
        "auth_code",
        "oauth_code",
        "code_verifier",
        "code_challenge",
    ];
    let key = key.as_bytes();
    MARKERS.iter().any(|marker| {
        key.windows(marker.len())
            .any(|window| window.eq_ignore_ascii_case(marker.as_bytes()))
    })
}

fn redact_auth_field(key: &str, value: &str) -> String {
    if is_credential_key(key) {
        return "<redacted>".to_string();
    }
    sanitize_log_value(value)
}

const MAX_LOG_KEY_BYTES: usize = 80;
const MAX_LOG_VALUE_BYTES: usize = 160;

fn sanitize_log_value(value: &str) -> String {
    let value = value.replace(['\n', '\r', '\t'], " ");
    let value = redact_url_queries(&value);
    truncate(&value, MAX_LOG_VALUE_BYTES)
}

fn redact_url_queries(value: &str) -> String {
    value
        .split(' ')
        .map(|word| {
            if (word.starts_with("http://") || word.starts_with("https://")) && word.contains('?') {
                let (base, _) = word.split_once('?').unwrap_or((word, ""));
                format!("{}?<redacted>", base)
            } else {
                word.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_removes_only_old_horon_agent_logs() {
        use std::time::{Duration, SystemTime};

        let dir = std::env::temp_dir().join(format!(
            "horon-agent-log-cleanup-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create temp log dir");

        let old_mtime = SystemTime::now() - Duration::from_secs(60 * 60 * 24 * 30); // 30 days

        let write = |name: &str, age_old: bool| {
            let path = dir.join(name);
            fs::write(&path, b"x").expect("create file");
            if age_old {
                let file = fs::File::options().write(true).open(&path).expect("open file");
                file.set_modified(old_mtime).expect("set mtime");
            }
            path
        };

        // Old log files that SHOULD be deleted.
        let old_log = write("horon-agent-2000-01-01.log", true);
        let old_desktop = write("horon-agent-desktop-2000-01-01.log", true);
        // Recent log file that SHOULD survive.
        let new_log = write("horon-agent-2099-01-01.log", false);
        // Non-log data that SHOULD survive even though it is old.
        let old_memory = write("memory-events-2000-01-01.jsonl", true);
        let old_other = write("notes-2000-01-01.txt", true);
        // A subdirectory (e.g. `memory/`) must never be removed.
        let subdir = dir.join("memory");
        fs::create_dir_all(&subdir).expect("create subdir");
        // The error log directory is pruned by the same rule and kept itself.
        let errors_dir = dir.join("errors");
        fs::create_dir_all(&errors_dir).expect("create errors dir");
        let old_error_log = write("errors/horon-agent-errors-2000-01-01.log", true);
        let new_error_log = write("errors/horon-agent-errors-2099-01-01.log", false);
        let old_error_note = write("errors/notes-2000-01-01.txt", true);

        cleanup_old_logs_in(&dir, Timestamp::now());

        assert!(!old_log.exists(), "old horon-agent log should be deleted");
        assert!(!old_desktop.exists(), "old desktop log should be deleted");
        assert!(new_log.exists(), "recent horon-agent log must survive");
        assert!(old_memory.exists(), "memory-events jsonl must survive");
        assert!(old_other.exists(), "unrelated files must survive");
        assert!(subdir.is_dir(), "subdirectories must survive");
        assert!(!old_error_log.exists(), "old error log should be deleted");
        assert!(new_error_log.exists(), "recent error log must survive");
        assert!(old_error_note.exists(), "unrelated files in errors/ must survive");
        assert!(errors_dir.is_dir(), "the errors directory must survive");

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn logger_rotates_main_file_when_local_calendar_day_changes() {
        let dir = tempfile::tempdir().expect("temp log dir");
        let day1 = Timestamp::from_timestamp(1_704_067_200, 0).expect("day1 timestamp"); // 2024-01-01 UTC
        let day2 = Timestamp::from_timestamp(1_704_067_200 + 86_400, 0).expect("day2 timestamp");
        let cal1 = day1.calendar_local().0;
        let cal2 = day2.calendar_local().0;
        assert_ne!(cal1.date(), cal2.date());

        let mut logger = Logger::open_in_at(dir.path(), day1).expect("open day 1 logger");
        logger.write_with_calendar(&cal1, ("WARN", Urgency::Now), "first day line", None, |_| {});
        logger.write_with_calendar(&cal2, ("WARN", Urgency::Now), "second day line", None, |_| {});

        let first_file = dir.path().join(format!("horon-agent-{}.log", cal1.date()));
        let second_file = dir.path().join(format!("horon-agent-{}.log", cal2.date()));
        let first_contents = fs::read_to_string(&first_file).expect("read day 1 log");
        let second_contents = fs::read_to_string(&second_file).expect("read day 2 log");
        assert!(first_contents.contains("first day line"));
        assert!(!first_contents.contains("second day line"));
        assert!(second_contents.contains("second day line"));
    }
}

#[cfg(test)]
#[path = "structured_line_tests.rs"]
mod structured_line_tests;
