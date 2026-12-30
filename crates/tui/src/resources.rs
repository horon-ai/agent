//! The `resources` status segment: what the processes this session's tools
//! started use of the machine, one entry per tool.
//!
//! The daemon answers the `resources` runtime command with one row per process
//! a tool started (a bash command, a background job, the Python kernel, an MCP
//! server the session owns, a watched command), each with its CPU and memory
//! share of the whole machine. The segment sums the rows of each tool and draws
//! the busiest few as `bash 31%/4% · eval 2%/1%`: CPU first, memory second.
//!
//! Nothing here reads the process table itself. The client asks the daemon,
//! and only while the answer can change: during a turn, or while the last
//! reading still listed a process. An idle session, a status line without the
//! segment, and a daemon that does not know the command cost no request.

use std::time::{Duration, Instant};

use horon_agent_sdk::api::ToolProcessUsage;

/// How often a reading is asked for while one is owed.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How long an unanswered reading blocks the next one. A reply lost with a
/// worker that restarted must not stop the segment for good.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Tools the segment names; the rest are in `/resources`.
const SEGMENT_TOOLS: usize = 3;

/// The segment's polling state and the text it draws.
#[derive(Debug, Default)]
pub struct ResourceState {
    /// The session the state belongs to; a switch starts over.
    session: Option<String>,
    /// The daemon refused the command, so this session is not asked again.
    unsupported: bool,
    /// When the last reading was asked for.
    asked: Option<Instant>,
    /// Whether that reading has not been answered yet.
    waiting: bool,
    /// The segment as the last reading drew it; empty when nothing runs.
    text: String,
}

impl ResourceState {
    /// The segment text, or `None` when no tool process runs.
    pub fn text(&self) -> Option<&str> {
        (!self.text.is_empty()).then_some(self.text.as_str())
    }

    /// Whether a reading is owed now, marking it asked when it is.
    ///
    /// `shown` says the status line draws the segment at all, and `turn` that
    /// a turn is in flight. Outside a turn a reading is owed once when the
    /// session is first seen, so a client attached to a session whose
    /// background job already runs shows it, and then only while the last
    /// reading listed a process: the segment clears itself once the last tool
    /// process exits and then stops asking.
    pub fn due(&mut self, session: Option<&str>, shown: bool, turn: bool, now: Instant) -> bool {
        if self.session.as_deref() != session {
            *self = Self {
                session: session.map(str::to_owned),
                ..Self::default()
            };
        }
        let idle = !turn && self.text.is_empty() && self.asked.is_some();
        if session.is_none() || !shown || self.unsupported || idle {
            return false;
        }
        let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at));
        if self.waiting && since(self.asked).is_some_and(|age| age < REPLY_TIMEOUT) {
            return false;
        }
        if since(self.asked).is_some_and(|age| age < POLL_INTERVAL) {
            return false;
        }
        self.asked = Some(now);
        self.waiting = true;
        true
    }

    /// How long until the next reading will be owed, or `None` when no reading
    /// needs a timer while the client sits idle.
    pub fn next_poll_in(&self, session: Option<&str>, shown: bool, turn: bool, now: Instant) -> Option<Duration> {
        let same_session = self.session.as_deref() == session;
        if session.is_none() || !shown || (same_session && self.unsupported) {
            return None;
        }
        if !same_session {
            return Some(Duration::ZERO);
        }
        if !turn && self.text.is_empty() && self.asked.is_some() {
            return None;
        }
        let Some(asked) = self.asked else {
            return Some(Duration::ZERO);
        };
        let wait_window = if self.waiting { REPLY_TIMEOUT } else { POLL_INTERVAL };
        Some(wait_window.saturating_sub(now.saturating_duration_since(asked)))
    }

    /// Take one reading for `session`; `None` means the daemon refused the
    /// command. Returns whether the segment changed.
    pub fn answered(&mut self, session: &str, processes: Option<&[ToolProcessUsage]>) -> bool {
        if self.session.as_deref() != Some(session) {
            return false;
        }
        self.waiting = false;
        let text = match processes {
            Some(rows) => segment_text(rows),
            None => {
                self.unsupported = true;
                String::new()
            }
        };
        let changed = text != self.text;
        self.text = text;
        changed
    }
}

/// One tool's summed share of the machine.
struct ToolShare<'a> {
    kind: &'a str,
    cpu: Option<f64>,
    memory: Option<f64>,
}

/// The segment for one reading: the busiest tools, CPU share first.
pub fn segment_text(rows: &[ToolProcessUsage]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut shares: Vec<ToolShare<'_>> = Vec::with_capacity(rows.len().min(8));
    for row in rows {
        let add = |total: Option<f64>, value: Option<f64>| match (total, value) {
            (Some(total), Some(value)) => Some(total + value),
            (total, value) => total.or(value),
        };
        match shares.iter_mut().find(|share| share.kind == row.kind) {
            Some(share) => {
                share.cpu = add(share.cpu, row.cpu_percent);
                share.memory = add(share.memory, row.memory_percent);
            }
            None => shares.push(ToolShare {
                kind: &row.kind,
                cpu: row.cpu_percent,
                memory: row.memory_percent,
            }),
        }
    }
    shares.sort_by(|a, b| {
        let key = |share: &ToolShare<'_>| (share.cpu.unwrap_or(0.0), share.memory.unwrap_or(0.0));
        let (a, b) = (key(a), key(b));
        b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1))
    });
    let mut out = String::with_capacity(shares.len().min(SEGMENT_TOOLS) * 16);
    for (index, share) in shares.iter().take(SEGMENT_TOOLS).enumerate() {
        if index > 0 {
            out.push_str(" · ");
        }
        out.push_str(short_kind(share.kind));
        out.push(' ');
        push_percent(&mut out, share.cpu);
        out.push('/');
        push_percent(&mut out, share.memory);
    }
    out
}

/// Append a share as a whole percentage, `?` when the machine's capacity is unknown.
fn push_percent(out: &mut String, value: Option<f64>) {
    use std::fmt::Write as _;
    match value {
        Some(value) if value.is_finite() => _ = write!(out, "{:.0}%", value.clamp(0.0, 100.0)),
        _ => out.push('?'),
    }
}

/// The name a tool kind takes on the status line.
fn short_kind(kind: &str) -> &str {
    match kind {
        "background" => "bg",
        other => other,
    }
}
