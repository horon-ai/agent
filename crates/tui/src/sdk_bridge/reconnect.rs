//! Coming back after the connection to the harness closed.
//!
//! An explicit `server reload` closes the socket for the handoff. An
//! update waits for open sessions to disconnect on their own.
//!
//! The worker therefore dials again and attaches to the session it was
//! following. For the first stretch it only dials: a launch while the old
//! process is still exec'ing would start a second daemon that races it for the
//! socket. After that a launch is allowed, so a daemon that really ended is
//! started again the way the first connection would have started it.

use std::time::{Duration, Instant};

use horon_agent_sdk::{ErrorKind, EventStream, HoronAgentClient};

use super::sessions::{self, Dial};
use super::upkeep::Upkeep;
use super::{AttachedSession, Incoming};
use crate::wake::Waking;

/// How long the worker only dials before it may start a runtime itself.
const DIAL_ONLY: Duration = Duration::from_secs(30);

/// How long the worker keeps trying before it leaves the client disconnected.
const GIVE_UP: Duration = Duration::from_secs(90);

/// The first wait, which doubles up to [`MAX_DELAY`].
const FIRST_DELAY: Duration = Duration::from_millis(250);
const MAX_DELAY: Duration = Duration::from_secs(2);

/// Minimum spacing between spawn retries once a launch has already failed, so a
/// broken config does not spawn dozens of failing processes over [`GIVE_UP`]
/// while dial-only attempts still reconnect promptly if the runtime returns.
const LAUNCH_FAILURE_COOLDOWN: Duration = Duration::from_secs(10);

/// What the next attempt should be, `elapsed` after the connection closed.
///
/// `None` once the worker should stop. Otherwise the wait before the attempt,
/// and whether that attempt may start a runtime.
///
/// The first attempt (`previous_delay.is_none()`) always dials without
/// launching so an immediate external restart wins cleanly. Subsequent attempts
/// may launch once [`DIAL_ONLY`] has elapsed or when the local runtime is
/// observably dead (no listener, no held instance lock, and no active reload).
pub(super) fn next_attempt(
    elapsed: Duration,
    previous_delay: Option<Duration>,
    runtime_dead: bool,
) -> Option<(Duration, bool)> {
    if elapsed >= GIVE_UP {
        return None;
    }
    let delay = previous_delay.map_or(FIRST_DELAY, |delay| (delay * 2).min(MAX_DELAY));
    Some((delay, may_launch(elapsed, previous_delay, runtime_dead)))
}

fn may_launch(elapsed: Duration, previous_delay: Option<Duration>, runtime_dead: bool) -> bool {
    elapsed >= DIAL_ONLY || (previous_delay.is_some() && runtime_dead)
}

fn may_launch_after_failure(
    elapsed: Duration,
    previous_delay: Option<Duration>,
    runtime_dead: bool,
    since_launch_failure: Option<Duration>,
) -> bool {
    may_launch(elapsed, previous_delay, runtime_dead)
        && since_launch_failure.is_none_or(|since| since >= LAUNCH_FAILURE_COOLDOWN)
}

fn format_give_up(seconds: u64, refused: Option<&str>) -> String {
    let base = format!("the server did not come back within {seconds} seconds; run horon again to reconnect");
    let Some(raw) = refused else {
        return base;
    };
    let clean = crate::look::strip_ansi_escapes(raw);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return base;
    }
    let mut lines = trimmed.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(first_raw) = lines.next() else {
        return base;
    };
    let first = first_raw.trim_end_matches(':').trim();
    let Some(detail) = lines.next() else {
        return format!("{base} ({first})");
    };
    let rest: Vec<&str> = lines.collect();
    if rest.is_empty() {
        format!("{base} ({first}: {detail})")
    } else {
        format!("{base} ({first}: {detail})\n{}", rest.join("\n"))
    }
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
    let mut refused = None;
    let mut last_launch_failure: Option<Instant> = None;
    while let Some((wait, _)) = next_attempt(started.elapsed(), delay, false) {
        std::thread::sleep(wait);
        let elapsed = started.elapsed();
        let runtime_dead = delay.is_some() && elapsed < DIAL_ONLY && dial.runtime_is_dead();
        let launch = may_launch_after_failure(elapsed, delay, runtime_dead, last_launch_failure.map(|at| at.elapsed()));
        delay = Some(wait);
        let options = if launch { dial.options() } else { dial.dial_only() };
        let client = match HoronAgentClient::connect(options) {
            Ok(client) => client,
            Err(error) => {
                if error.kind == ErrorKind::LaunchFailed {
                    refused = Some(error.to_string());
                    last_launch_failure = Some(Instant::now());
                }
                continue;
            }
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
    Err(format_give_up(GIVE_UP.as_secs(), refused.as_deref()))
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
pub(super) fn recover(
    dial: &Dial,
    socket: &str,
    events: &Waking<Incoming>,
    followed: Followed<'_>,
    upkeep: &mut Upkeep,
) -> bool {
    let (client, stream, session_id, working_dir) = followed;
    // The dial can take a while against a server still starting; the client
    // says it is trying rather than leaving the closed banner up meanwhile.
    if events.send(Incoming::Reconnecting).is_err() {
        return false;
    }
    let back = match reconnect(dial, session_id, working_dir.as_deref(), socket) {
        Ok(back) => back,
        Err(reason) => {
            drop(events.send(Incoming::ReconnectFailed(reason)));
            return false;
        }
    };
    if back.working_dir.is_some() {
        working_dir.clone_from(&back.working_dir);
    }
    restore(events, back, client, stream, session_id, upkeep)
}

/// Move the worker onto the restored connection and tell the client.
///
/// The lists that belong to the session (skills, package commands, todos,
/// spending) are read again on the new connection, as an attach reads them.
/// Answers whether the UI is still listening.
pub(super) fn restore(
    events: &Waking<Incoming>,
    back: Restored,
    client: &mut HoronAgentClient,
    stream: &mut EventStream,
    session_id: &mut String,
    upkeep: &mut Upkeep,
) -> bool {
    *client = back.client;
    sessions::follow(&back.session, back.stream, session_id, stream);
    let reconnected = Incoming::Reconnected {
        session: Box::new(back.session),
        working_dir: back.working_dir,
        replaced: back.replaced,
    };
    // The work the restart cut off is this client's to continue: it was watching.
    upkeep.goes_on = !back.replaced;
    events.send(reconnected).is_ok()
        && upkeep.read_lists(events, client, session_id)
        && super::report_todos(events, client, session_id)
        && upkeep.read_usage(events, client, session_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_local_runtime_launches_after_first_dial_while_reload_waits_full_window() {
        // Attempt 0 always dials without launching even when the runtime looks dead.
        assert_eq!(next_attempt(Duration::ZERO, None, true), Some((FIRST_DELAY, false)));

        // Attempt 1 launches promptly (< 1s) when the local runtime is observably dead.
        assert_eq!(
            next_attempt(FIRST_DELAY, Some(FIRST_DELAY), true),
            Some((Duration::from_millis(500), true))
        );

        // When a reload or handover is still active (`runtime_dead = false`),
        // attempts remain dial-only until DIAL_ONLY (30s) has elapsed.
        assert_eq!(
            next_attempt(Duration::from_secs(29), Some(MAX_DELAY), false),
            Some((MAX_DELAY, false))
        );
        assert_eq!(next_attempt(DIAL_ONLY, Some(MAX_DELAY), false), Some((MAX_DELAY, true)));

        // After GIVE_UP (90s), reconnect stops.
        assert_eq!(next_attempt(GIVE_UP, Some(MAX_DELAY), true), None);

        // Explicit custom/forwarded `--socket` endpoints are not local to this
        // machine's locks/markers and must preserve the 30s dial-only window.
        let forwarded = Dial::of(&horon_agent_sdk::ConnectOptions {
            socket_path: Some(std::path::PathBuf::from("/nonexistent/forwarded-api.sock")),
            ensure_runtime: true,
            ..horon_agent_sdk::ConnectOptions::default()
        });
        assert!(!forwarded.runtime_is_dead());
    }

    #[test]
    fn launch_failure_cooldown_throttles_spawns_and_give_up_formats_clean_single_banner_line() {
        assert!(!may_launch_after_failure(
            Duration::from_secs(5),
            Some(MAX_DELAY),
            true,
            Some(Duration::from_secs(2)),
        ));
        assert!(may_launch_after_failure(
            Duration::from_secs(15),
            Some(MAX_DELAY),
            true,
            Some(LAUNCH_FAILURE_COOLDOWN),
        ));

        let multi = format_give_up(
            90,
            Some(
                "launch_failed: the harness API bridge exited at once (exit status: 1):\n\x1b[31mconfig.toml: line 3\x1b[0m\nsecond detail",
            ),
        );
        let mut lines = multi.lines();
        let first = lines.next().expect("banner line");
        assert!(
            first.contains("config.toml: line 3") && first.ends_with(')'),
            "banner line must include detail with closed parens: {first}"
        );
        assert!(!first.contains('\x1b') && !first.contains("[31m"), "{first}");
        assert_eq!(lines.next(), Some("second detail"));
    }
}
