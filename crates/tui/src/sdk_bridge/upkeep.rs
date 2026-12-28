//! What the worker does for the session it follows without being asked: the
//! lists it reads for itself, the failovers it confirms, and the turn a server
//! reload cut off.

use std::time::Duration;

use horon_agent_sdk::api::ApiEvent;
use horon_agent_sdk::{Error, HoronAgentClient};

use super::{Incoming, package_commands, runtime, sessions, skills};
use crate::wake::Waking;

#[derive(Default)]
pub(super) struct Upkeep {
    /// A turn held the session when its lists were asked for.
    lists_due: bool,
    /// A turn held the session when its context window was asked for.
    usage_due: bool,
    /// The connection came back after a loss, so a turn the harness reports as
    /// cut off is one this client was watching. A session a person opens says
    /// nothing until they do.
    pub(super) goes_on: bool,
}

impl Upkeep {
    /// Send the skills and the package commands of the session, reporting whether
    /// the UI is still listening.
    ///
    /// The client reads them on its own behalf, so a failure is one notice and
    /// not a refused command. A session at work answers neither: they are read
    /// again when its turn ends.
    pub(super) fn read_lists(
        &mut self,
        events: &Waking<Incoming>,
        client: &HoronAgentClient,
        session_id: &str,
    ) -> bool {
        self.lists_due = false;
        self.report(events, "the skills", skills::read(client, session_id, false))
            && self.report(
                events,
                "the package commands",
                package_commands::read(client, session_id),
            )
    }

    /// Send the spending the runtime reported, reporting whether the UI is still
    /// listening.
    ///
    /// A harness that does not serve the report is silent rather than warning:
    /// the read happens on the client's own behalf, not because the user asked,
    /// and a status segment that cannot be filled is no reason to put a line in
    /// the transcript. A daemon that answers with a value nobody recorded sends
    /// an empty snapshot, which the segment hides.
    pub(super) fn read_usage(
        &mut self,
        events: &Waking<Incoming>,
        client: &HoronAgentClient,
        session_id: &str,
    ) -> bool {
        self.usage_due = false;
        match runtime::usage(client, session_id, &mut self.usage_due) {
            Some(snapshot) => events.send(Incoming::Usage(snapshot)).is_ok(),
            None => true,
        }
    }

    fn report(&mut self, events: &Waking<Incoming>, what: &str, list: Result<Option<Incoming>, Error>) -> bool {
        let incoming = match list {
            Ok(Some(incoming)) => incoming,
            Ok(None) => return true,
            Err(error) if is_busy(&error) => {
                self.lists_due = true;
                return true;
            }
            Err(error) => Incoming::Notice(format!("could not list {what}: {error}")),
        };
        events.send(incoming).is_ok()
    }

    /// Answer the events of one pass, reporting whether the UI is still listening.
    pub(super) fn serve(
        &mut self,
        events: &Waking<Incoming>,
        client: &HoronAgentClient,
        session_id: &str,
        seen: Vec<ApiEvent>,
    ) -> bool {
        let mut listening = true;
        for event in &seen {
            match event {
                ApiEvent::SessionRecovery {
                    session_id: owner,
                    continuation_message,
                    ..
                } if owner == session_id && std::mem::take(&mut self.goes_on) => {
                    let sent = client.send_system_reminder(session_id, continuation_message);
                    listening &= events
                        .send(match sent {
                            Ok(()) => Incoming::GoingOn,
                            Err(error) => Incoming::Notice(format!("could not continue the interrupted work: {error}")),
                        })
                        .is_ok();
                }
                ApiEvent::TurnDone { session_id: owner, .. }
                    if owner == session_id && (self.lists_due || self.usage_due) =>
                {
                    // The turn lets go of the session a moment after it reports
                    // its end.
                    for _ in 0..5 {
                        std::thread::sleep(Duration::from_millis(50));
                        if self.lists_due {
                            listening &= self.read_lists(events, client, session_id);
                        }
                        if self.usage_due {
                            listening &= self.read_usage(events, client, session_id);
                        }
                        if !(self.lists_due || self.usage_due) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        // The report comes before the answer to the attach, so the first pass
        // after it has read it.
        if std::mem::take(&mut self.goes_on) {
            listening &= events.send(Incoming::NothingGoesOn).is_ok();
        }
        sessions::ack_failovers(client, seen, session_id);
        listening
    }
}

/// Whether the harness answered that a turn holds the session.
pub(super) fn is_busy(error: &Error) -> bool {
    error.to_string().contains("Session is busy")
}
