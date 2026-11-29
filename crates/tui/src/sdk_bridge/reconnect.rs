//! Coming back after the connection to the harness closed.
//!
//! The usual reason is a server reload: `horon update`, run here with
//! `/update` or from any other terminal or agent, installs the new binary and
//! asks the daemon to exec into it. The daemon keeps every session across the
//! exec, but the socket closes for the second or two the handoff takes, and a
//! client that stopped there left the user looking at a dead screen.
//!
//! The worker therefore dials again and attaches to the session it was
//! following. For the first stretch it only dials: a launch while the old
//! process is still exec'ing would start a second daemon that races it for the
//! socket. After that a launch is allowed, so a daemon that really ended is
//! started again the way the first connection would have started it.

use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use horon_agent_sdk::{ErrorKind, EventStream, HoronAgentClient};

use super::sessions::{self, Dial};
use super::{AttachedSession, Incoming};

/// How long the worker only dials before it may start a runtime itself.
const DIAL_ONLY: Duration = Duration::from_secs(30);

/// How long the worker keeps trying before it leaves the client disconnected.
const GIVE_UP: Duration = Duration::from_secs(90);

/// The first wait, which doubles up to [`MAX_DELAY`].
const FIRST_DELAY: Duration = Duration::from_millis(250);
const MAX_DELAY: Duration = Duration::from_secs(2);

/// What the next attempt should be, `elapsed` after the connection closed.
///
/// `None` once the worker should stop. Otherwise the wait before the attempt,
/// and whether that attempt may start a runtime.
pub(super) fn next_attempt(elapsed: Duration, previous_delay: Option<Duration>) -> Option<(Duration, bool)> {
    if elapsed >= GIVE_UP {
        return None;
    }
    let delay = previous_delay.map_or(FIRST_DELAY, |delay| (delay * 2).min(MAX_DELAY));
    Some((delay, elapsed >= DIAL_ONLY))
}

/// A connection attached to the session again.
pub(super) struct Restored {
    pub client: HoronAgentClient,
    pub stream: EventStream,
    pub session: AttachedSession,
    pub working_dir: Option<String>,
    /// The harness no longer had the session, so this is a new one.
    pub replaced: bool,
}

/// Dial again until the session answers, or until the window closes.
///
/// A session the harness no longer has is one that never stored a message: the
/// daemon keeps such a session only in memory, so a restart forgets it. There is
/// nothing of it to lose, and the client gets a new session in the same
/// directory instead of a dead screen.
///
/// The error is the sentence the client shows when it stays disconnected.
pub(super) fn reconnect(
    dial: &Dial,
    session_id: &str,
    working_dir: Option<&str>,
    socket: &str,
) -> Result<Restored, String> {
    let started = Instant::now();
    let mut delay = None;
    while let Some((wait, launch)) = next_attempt(started.elapsed(), delay) {
        std::thread::sleep(wait);
        delay = Some(wait);
        let options = if launch { dial.options() } else { dial.dial_only() };
        let Ok(client) = HoronAgentClient::connect(options) else {
            continue;
        };
        // Subscribed before the attach for the reason the first connection
        // gives: the identity event is published while the request is in
        // flight.
        let stream = client.events(None);
        match sessions::resumed(&client, session_id, socket) {
            Ok((session, working_dir)) => {
                return Ok(Restored {
                    client,
                    stream,
                    session,
                    working_dir,
                    replaced: false,
                });
            }
            // The connection that asked is spent on the refused attach, so the
            // new session gets a connection of its own, as `/new` does.
            Err(error) if matches!(error.kind, ErrorKind::UnknownSession { .. }) => {
                let (client, stream, session, working_dir) =
                    sessions::created(dial, working_dir, socket).map_err(|error| {
                        format!("the server restarted without this session, and a new one could not start: {error}")
                    })?;
                return Ok(Restored {
                    client,
                    stream,
                    session,
                    working_dir,
                    replaced: true,
                });
            }
            // The daemon behind the bridge may still be coming up.
            Err(_) => {}
        }
    }
    Err(format!(
        "the server did not come back within {} seconds; run horon again to reconnect",
        GIVE_UP.as_secs()
    ))
}

/// What the worker follows, which a reconnect moves onto the new connection.
pub(super) type Followed<'a> = (
    &'a mut HoronAgentClient,
    &'a mut EventStream,
    &'a mut String,
    &'a mut Option<String>,
);

/// Reconnect after the stream closed and move the worker onto the result.
///
/// Answers whether the worker goes on. When it cannot, the client is told why
/// and stays disconnected.
pub(super) fn recover(dial: &Dial, socket: &str, events: &Sender<Incoming>, followed: Followed<'_>) -> bool {
    let (client, stream, session_id, working_dir) = followed;
    let back = match reconnect(dial, session_id, working_dir.as_deref(), socket) {
        Ok(back) => back,
        Err(reason) => {
            drop(events.send(Incoming::Notice(reason)));
            return false;
        }
    };
    if back.working_dir.is_some() {
        working_dir.clone_from(&back.working_dir);
    }
    restore(events, back, client, stream, session_id)
}

/// Move the worker onto the restored connection and tell the client.
///
/// The lists that belong to the session (skills, package commands, todos,
/// spending) are read again on the new connection, as an attach reads them.
/// Answers whether the UI is still listening.
pub(super) fn restore(
    events: &Sender<Incoming>,
    back: Restored,
    client: &mut HoronAgentClient,
    stream: &mut EventStream,
    session_id: &mut String,
) -> bool {
    *client = back.client;
    sessions::follow(&back.session, back.stream, session_id, stream);
    let reconnected = Incoming::Reconnected {
        session: Box::new(back.session),
        working_dir: back.working_dir,
        replaced: back.replaced,
    };
    events.send(reconnected).is_ok()
        && super::report_skills(events, super::skills::read(client, session_id, false))
        && super::report_package_commands(events, super::package_commands::read(client, session_id))
        && super::report_todos(events, client, session_id)
        && super::report_usage(events, client, session_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_backs_off_and_only_dials_while_a_reload_may_be_exec_ing() {
        assert_eq!(
            next_attempt(Duration::ZERO, None),
            Some((Duration::from_millis(250), false))
        );
        assert_eq!(
            next_attempt(Duration::from_secs(1), Some(Duration::from_millis(250))),
            Some((Duration::from_millis(500), false))
        );
        assert_eq!(
            next_attempt(Duration::from_secs(10), Some(Duration::from_secs(2))),
            Some((Duration::from_secs(2), false)),
            "the wait stops growing at two seconds"
        );
        assert_eq!(
            next_attempt(Duration::from_secs(31), Some(Duration::from_secs(2))),
            Some((Duration::from_secs(2), true)),
            "after thirty seconds a dead runtime may be started again"
        );
    }

    #[test]
    fn reconnect_gives_up_after_ninety_seconds() {
        assert_eq!(
            next_attempt(Duration::from_secs(90), Some(Duration::from_secs(2))),
            None
        );
    }
}
