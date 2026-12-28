//! What the running response of a session has published so far.
//!
//! The stored history a client receives on attach ends before the response that
//! is still running, and only later events follow. A client that attached in the
//! middle, a reconnecting one included, showed the rest of an answer without its
//! beginning, and the result of a tool it never saw start. The attach therefore
//! sends the beginning again between the history and the live events.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use tokio::sync::{RwLock, mpsc};

use super::state::{SwarmMember, register_event_sender_in};
use crate::protocol::{HistoryMessage, ServerEvent};

#[derive(Clone)]
enum Part {
    Text(String),
    Reasoning(String),
    Call {
        id: String,
        name: String,
        input: String,
        executing: bool,
        done: Option<Box<ServerEvent>>,
    },
}

/// The parts of one response, in the order they started.
#[derive(Clone, Default)]
struct LiveResponse {
    parts: Vec<Part>,
    /// The provider finished it. Its tools may still run.
    ended: bool,
}

static RUNNING: LazyLock<Mutex<HashMap<String, LiveResponse>>> = LazyLock::new(Mutex::default);

fn running() -> MutexGuard<'static, HashMap<String, LiveResponse>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Note a published event of `session_id`.
///
/// Call it under the same lock that picks the receivers of the event, so an
/// attaching client gets each event from here or live, and never twice.
pub(super) fn record(session_id: &str, event: &ServerEvent) {
    match event {
        ServerEvent::TextDelta { .. }
        | ServerEvent::ReasoningDelta { .. }
        | ServerEvent::ToolStart { .. }
        | ServerEvent::TextReplace { .. }
        | ServerEvent::TextSuffixReplace { .. }
        | ServerEvent::ToolInput { .. }
        | ServerEvent::ToolExec { .. }
        | ServerEvent::ToolDone { .. }
        | ServerEvent::MessageEnd { .. } => {
            running().entry(session_id.to_string()).or_default().note(event);
        }
        ServerEvent::RetryRollback { .. }
        | ServerEvent::History(_)
        | ServerEvent::Done { .. }
        | ServerEvent::Error { .. }
        | ServerEvent::Interrupted
        | ServerEvent::TurnStopped { .. } => {
            running().remove(session_id);
        }
        _ => {}
    }
}

impl LiveResponse {
    fn note(&mut self, event: &ServerEvent) {
        let starts_a_part = matches!(
            event,
            ServerEvent::TextDelta { .. } | ServerEvent::ReasoningDelta { .. } | ServerEvent::ToolStart { .. }
        );
        if self.ended && starts_a_part {
            *self = Self::default();
        }
        match event {
            ServerEvent::TextDelta { text } => match self.parts.last_mut() {
                Some(Part::Text(so_far)) => so_far.push_str(text),
                _ => self.parts.push(Part::Text(text.clone())),
            },
            ServerEvent::ReasoningDelta { text } => match self.parts.last_mut() {
                Some(Part::Reasoning(so_far)) => so_far.push_str(text),
                _ => self.parts.push(Part::Reasoning(text.clone())),
            },
            ServerEvent::TextReplace { text } => {
                self.parts.retain(|part| !matches!(part, Part::Text(_)));
                self.parts.push(Part::Text(text.clone()));
            }
            ServerEvent::TextSuffixReplace { old_text, new_text } => {
                let last = self.parts.iter_mut().rev().find_map(|part| match part {
                    Part::Text(text) => Some(text),
                    _ => None,
                });
                if let Some(text) = last
                    && text.ends_with(old_text.as_str())
                {
                    text.truncate(text.len() - old_text.len());
                    text.push_str(new_text);
                }
            }
            ServerEvent::ToolStart { id, name } => self.parts.push(Part::Call {
                id: id.clone(),
                name: name.clone(),
                input: String::new(),
                executing: false,
                done: None,
            }),
            ServerEvent::ToolInput { id, delta } => {
                let call = self.parts.iter_mut().rev().find_map(|part| match part {
                    Part::Call { id: call, input, .. } if id.as_ref().is_none_or(|id| id == call) => Some(input),
                    _ => None,
                });
                if let Some(input) = call {
                    input.push_str(delta);
                }
            }
            ServerEvent::ToolExec { id, .. } | ServerEvent::ToolDone { id, .. } => {
                let call = self.parts.iter_mut().find_map(|part| match part {
                    Part::Call {
                        id: call,
                        executing,
                        done,
                        ..
                    } if call == id => Some((executing, done)),
                    _ => None,
                });
                if let Some((executing, done)) = call {
                    *executing = true;
                    if matches!(event, ServerEvent::ToolDone { .. }) {
                        *done = Some(Box::new(event.clone()));
                    }
                }
            }
            ServerEvent::MessageEnd { .. } => self.ended = true,
            _ => {}
        }
    }

    /// The events that show what `history` does not hold yet.
    fn events_after(self, history: &[HistoryMessage]) -> Vec<ServerEvent> {
        let ended = self.ended;
        let stored_text = |text: &str| {
            ended
                && history
                    .iter()
                    .rev()
                    .take_while(|row| row.role != "user")
                    .any(|row| row.role == "assistant" && row.content.trim() == text.trim())
        };
        let stored_call = |id: &str| {
            history
                .iter()
                .any(|row| row.tool_data.as_ref().is_some_and(|call| call.id == id))
        };
        let mut events = Vec::new();
        for part in self.parts {
            match part {
                Part::Text(text) if !stored_text(&text) => events.push(ServerEvent::TextDelta { text }),
                // The reasoning of a finished response is part of its stored message.
                Part::Reasoning(text) if !ended => events.push(ServerEvent::ReasoningDelta { text }),
                Part::Text(_) | Part::Reasoning(_) => {}
                Part::Call {
                    id,
                    name,
                    input,
                    executing,
                    done,
                } if !stored_call(&id) => {
                    events.push(ServerEvent::ToolStart {
                        id: id.clone(),
                        name: name.clone(),
                    });
                    if !input.is_empty() {
                        events.push(ServerEvent::ToolInput {
                            id: Some(id.clone()),
                            delta: input,
                        });
                    }
                    if executing {
                        events.push(ServerEvent::ToolExec { id, name });
                    }
                    events.extend(done.map(|done| *done));
                }
                Part::Call { .. } => {}
            }
        }
        if ended && !events.is_empty() {
            events.push(ServerEvent::MessageEnd { stop_reason: None });
        }
        events
    }
}

/// The live events of one attaching connection, held until its history is out.
pub(super) struct HeldEvents {
    members: Members,
    session_id: String,
    connection_id: String,
    so_far: Option<LiveResponse>,
    held: mpsc::UnboundedReceiver<ServerEvent>,
}

type Members = Arc<RwLock<HashMap<String, SwarmMember>>>;

/// Attach `connection_id` to the live events of `session_id`, holding them.
pub(super) async fn hold(members: &Members, session_id: &str, connection_id: &str) -> HeldEvents {
    let (hold, held) = mpsc::unbounded_channel();
    let mut registered = members.write().await;
    register_event_sender_in(&mut registered, session_id, connection_id, hold);
    HeldEvents {
        members: Arc::clone(members),
        session_id: session_id.to_string(),
        connection_id: connection_id.to_string(),
        so_far: running().get(session_id).cloned(),
        held,
    }
}

impl HeldEvents {
    /// Send what the history just shown lacks, then the held events, then live ones.
    pub(super) async fn release(mut self, client: &mpsc::UnboundedSender<ServerEvent>) {
        let mut members = self.members.write().await;
        let history = super::session_observation::conversation(&self.session_id);
        let so_far = self.so_far.take().map(|response| response.events_after(&history));
        let mut open = so_far.into_iter().flatten().all(|event| client.send(event).is_ok());
        while open && let Ok(event) = self.held.try_recv() {
            open = client.send(event).is_ok();
        }
        register_event_sender_in(&mut members, &self.session_id, &self.connection_id, client.clone());
    }
}

#[cfg(test)]
#[path = "live_response_tests.rs"]
mod tests;
