//! The rows of the session list, and reading what each session was about.
//!
//! One request names every stored session with its title. The preview and the
//! words a filter finds a session by take a read of its conversation each, a few
//! milliseconds for a long one. The list waits only for the newest ones; the rest
//! are read over a second connection while it is on screen.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horon_agent_sdk::api::{ApiEvent, ApiRequest, SessionInfo};
use horon_agent_sdk::{Error, ErrorKind, HoronAgentClient};

use super::sessions::{self, Dial};
use super::{Incoming, SessionRow, detail, picker_sessions, title_of};
use crate::wake::Waking;

/// How long the list may wait for the previews of the newest sessions.
const FIRST_READ: Duration = Duration::from_millis(150);

/// How often the previews read later are handed over.
const HAND_OVER: Duration = Duration::from_millis(150);

/// Whether the list the previews are read for is still on screen.
#[derive(Debug, Clone)]
pub struct Wanted(Arc<AtomicBool>);

impl Wanted {
    pub(crate) fn no_longer(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl PartialEq for Wanted {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Answer the session list, and go on reading in the background.
pub(super) fn open(
    client: &HoronAgentClient,
    current: &str,
    working_dir: Option<&str>,
    archived: bool,
    dial: &Dial,
    events: &Waking<Incoming>,
) -> Result<Incoming, Error> {
    let mut sessions = stored(client, archived)?;
    picker_sessions(&mut sessions, working_dir, archived);
    let started = Instant::now();
    let mut unread = Vec::new();
    let mut rows = Vec::with_capacity(sessions.len());
    for session in sessions {
        if started.elapsed() < FIRST_READ {
            rows.push(row(&session, current, sessions::peek(client, &session.session_id)));
        } else {
            rows.push(row(&session, current, Vec::new()));
            unread.push(session);
        }
    }
    if !unread.is_empty() {
        let (dial, events, current) = (dial.clone(), events.clone(), current.to_string());
        std::thread::spawn(move || read(&dial, &events, &current, unread, archived));
    }
    Ok(if archived {
        Incoming::ArchivedSessions(rows)
    } else {
        Incoming::Sessions(rows)
    })
}

/// Read the rest, newest first, until the list is gone.
fn read(dial: &Dial, events: &Waking<Incoming>, current: &str, unread: Vec<SessionInfo>, archived: bool) {
    // Without a second connection the rows keep their titles, which is what the
    // user picks by.
    let Ok(client) = HoronAgentClient::connect(dial.options()) else {
        return;
    };
    let wanted = Wanted(Arc::new(AtomicBool::new(true)));
    let mut rows = Vec::new();
    let mut handed_over = Instant::now();
    let left = unread.len();
    for (index, session) in unread.iter().enumerate() {
        rows.push(row(session, current, sessions::peek(&client, &session.session_id)));
        if handed_over.elapsed() < HAND_OVER && index + 1 < left {
            continue;
        }
        let read = Incoming::SessionsRead {
            rows: std::mem::take(&mut rows),
            archived,
            wanted: wanted.clone(),
        };
        if events.send(read).is_err() || !wanted.0.load(Ordering::Relaxed) {
            return;
        }
        handed_over = Instant::now();
    }
}

fn stored(client: &HoronAgentClient, archived: bool) -> Result<Vec<SessionInfo>, Error> {
    if !archived {
        return client.list_sessions();
    }
    match client
        .request(ApiRequest::ListSessions {
            include_archived: true,
            limit: None,
        })?
        .event
    {
        ApiEvent::Sessions { sessions } => Ok(sessions),
        ApiEvent::Error { code, message, details } => {
            Err(Error::new(ErrorKind::Harness(code), message).with_details(details))
        }
        _ => Err(Error::new(
            ErrorKind::UnexpectedReply,
            "the daemon did not return a session list",
        )),
    }
}

/// One row; `messages` is what the preview and a missing title are made from.
fn row(session: &SessionInfo, current: &str, messages: Vec<horon_agent_sdk::api::HistoryMessage>) -> SessionRow {
    let label = title_of(session)
        .or_else(|| sessions::first_user_text(&messages))
        .unwrap_or_else(|| session.session_id.clone());
    SessionRow {
        id: session.session_id.clone(),
        label,
        detail: detail(session),
        current: session.session_id == current,
        preview: sessions::preview(session, &messages),
    }
}
