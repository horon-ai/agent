//! Sending a message into the running turn, and taking messages back.
//!
//! One request in, one answer out. A steer's answer is not its injection: the
//! daemon acknowledges a soft interrupt when it queues it, and the injection
//! event naming the id is what says the model read it. The id travels in the
//! answer so the client settles exactly the message the request carried, and a
//! refusal hands that message back instead of losing it.
//!
//! A withdraw asks the daemon to drop queued messages by id. The daemon decides
//! against injection atomically, so an id it reports as cancelled was never
//! read; the client sends those again or returns them to the editor, as the
//! purpose that travels with the answer says.

use horon_agent_sdk::{Error, HoronAgentClient};

use super::{Command, CommandPoll, Incoming, Step, WithdrawPurpose};
use crate::wake::Waking;

/// The capability a daemon advertises when it carries soft-interrupt ids.
const IDS: &str = "soft_interrupt_ids";

/// What a refusal reads as before the harness's own sentence.
const REFUSAL: &str = "could not send the message into the turn";

/// What a failed withdraw reads as before the harness's own sentence.
const WITHDRAW_REFUSAL: &str = "could not take back the queued messages";

/// Why the worker sends nothing for a command made for a session it has left.
const SESSION_MOVED: &str = "the session changed before the request was sent";

/// How many busy pump passes a held answer waits for an empty read before it
/// is sent anyway.
///
/// A stream that never pauses must not hold an answer for ever; four full
/// passes cover far more events than were ever ahead of one reply.
pub(super) const HOLD_PASSES: u8 = 4;

/// Steer and withdraw answers, held until the events the stream already held
/// when they came back have reached the client.
///
/// The daemon writes an injection event before it answers a request that raced
/// it, and an injection read after the answer would settle a message the answer
/// had already handed back.
#[derive(Debug, Default)]
pub(super) struct Held {
    pub(super) answers: Vec<Incoming>,
    pub(super) passes: u8,
}

impl Held {
    /// Answer a steer or a withdraw and hold the answer, so the pass reads as
    /// idle; any other poll is handed back for the worker's general path.
    ///
    /// A command made for a session the worker has left is refused rather than
    /// sent to the one it follows now.
    pub(super) fn serve(&mut self, client: &HoronAgentClient, session_id: &str, poll: CommandPoll) -> CommandPoll {
        let CommandPoll::Command(command) = poll else {
            return poll;
        };
        let moved = |owner: Option<String>| owner.is_some_and(|owner| owner != session_id);
        let answer = match command {
            Command::Steer {
                session_id: owner,
                id,
                text,
                images,
            } => {
                if moved(owner) {
                    Incoming::SteerFailed {
                        id,
                        message: SESSION_MOVED.to_string(),
                        lost: false,
                    }
                } else {
                    send(client, session_id, &id, &text, images)
                }
            }
            Command::Withdraw {
                session_id: owner,
                ids,
                purpose,
            } => {
                if moved(owner) {
                    Incoming::WithdrawFailed {
                        ids,
                        purpose,
                        message: SESSION_MOVED.to_string(),
                    }
                } else {
                    withdraw(client, session_id, ids, purpose)
                }
            }
            other => return CommandPoll::Command(other),
        };
        self.answers.push(answer);
        CommandPoll::Idle
    }

    /// Send the answers this pump pass releases; `false` once the client is
    /// gone.
    pub(super) fn release(&mut self, events: &Waking<Incoming>, step: Step) -> bool {
        self.take(step).into_iter().all(|answer| events.send(answer).is_ok())
    }

    /// The held answers that may reach the client after this pump pass, in the
    /// order they came back.
    ///
    /// An answer waits for a pass that ended on an empty read (`Idle`), a
    /// closed stream (nothing more will arrive) or [`HOLD_PASSES`] busy passes
    /// in a row. Nothing leaves once the client is gone.
    pub(super) fn take(&mut self, step: Step) -> Vec<Incoming> {
        if self.answers.is_empty() || step == Step::UiGone {
            self.passes = 0;
            return Vec::new();
        }
        self.passes = self.passes.saturating_add(1);
        if step == Step::Flowing && self.passes < HOLD_PASSES {
            return Vec::new();
        }
        self.passes = 0;
        std::mem::take(&mut self.answers)
    }
}

/// Inject `text` and the images its markers name into the session this
/// connection follows, as a message that waits for the next delivery point
/// rather than stopping the running tools.
///
/// The session id and the client are the ones the worker holds when the command
/// is served, never ones captured by the client that asked: a `/new` replaces
/// the connection, and [`Held::serve`] has already refused a steer made for
/// another session.
fn send(client: &HoronAgentClient, session_id: &str, id: &str, text: &str, images: Vec<(String, String)>) -> Incoming {
    let tracked = client.supports(IDS);
    let result = client.soft_interrupt_with_id(session_id, text, images, false, tracked.then_some(id));
    answer(result, id, tracked)
}

/// The answer one soft-interrupt request produces.
///
/// The failure is carried inside the answer rather than up to the worker: the
/// client has a message to put back, which the worker's own failure path would
/// report as a request with nothing to restore.
pub(super) fn answer(result: Result<(), Error>, id: &str, tracked: bool) -> Incoming {
    match result {
        Ok(()) => Incoming::Steered {
            id: id.to_string(),
            tracked,
        },
        Err(error) => Incoming::SteerFailed {
            id: id.to_string(),
            lost: super::lost_connection(&error),
            message: format!("{REFUSAL}: {}", super::messages::reason(&error)),
        },
    }
}

/// Ask the daemon to drop the queued messages `ids` names.
///
/// A daemon without ids cannot drop one message without dropping every other
/// client's, so the request is refused here rather than sent.
fn withdraw(client: &HoronAgentClient, session_id: &str, ids: Vec<String>, purpose: WithdrawPurpose) -> Incoming {
    if !client.supports(IDS) {
        return Incoming::WithdrawFailed {
            ids,
            purpose,
            message: format!("{WITHDRAW_REFUSAL}: the harness cannot take one message back"),
        };
    }
    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
    withdrawn(client.cancel_soft_interrupts_by_id(session_id, &names), ids, purpose)
}

/// The answer one withdraw produces.
pub(super) fn withdrawn(
    result: Result<(Vec<String>, Vec<String>), Error>,
    ids: Vec<String>,
    purpose: WithdrawPurpose,
) -> Incoming {
    match result {
        Ok((cancelled, not_queued)) => Incoming::Withdrawn {
            cancelled,
            not_queued,
            purpose,
        },
        Err(error) => Incoming::WithdrawFailed {
            ids,
            purpose,
            message: format!("{WITHDRAW_REFUSAL}: {}", super::messages::reason(&error)),
        },
    }
}
