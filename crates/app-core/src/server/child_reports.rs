//! The end of a swarm child, told to whoever started it.

use crate::bus::{Bus, BusEvent, SwarmAwaitCompleted};
use tokio::sync::broadcast::{Receiver, error::RecvError};

/// Announce that a child ended its work, and word it for its parent.
pub(super) fn child_ended(
    session_id: &str,
    name: &str,
    status: &str,
    detail: &Option<String>,
    report: &Option<String>,
) -> String {
    Bus::global().publish(BusEvent::SwarmChildEnded {
        session_id: session_id.to_string(),
        name: name.to_string(),
        status: status.to_string(),
        report: report.as_ref().or(detail.as_ref()).cloned(),
    });
    horon_agent_swarm_core::completion_notification_message(name, status, report.as_deref())
}

/// Announce that a child was stopped before finishing its own completion path.
pub(super) fn child_stopped(session_id: &str, name: Option<String>) {
    Bus::global().publish(BusEvent::SwarmChildEnded {
        session_id: session_id.to_string(),
        name: name.unwrap_or_else(|| session_id.to_string()),
        status: "stopped".to_string(),
        report: None,
    });
}

/// Publishes a terminal `SwarmChildEnded` if a spawned child task exits early
/// (for example via panic or abort) without reaching normal status completion.
pub(super) struct EndGuard {
    session_id: String,
    armed: bool,
}

impl EndGuard {
    pub(super) fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            armed: true,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        if self.armed {
            Bus::global().publish(BusEvent::SwarmChildEnded {
                session_id: self.session_id.clone(),
                name: self.session_id.clone(),
                status: "failed".to_string(),
                report: None,
            });
        }
    }
}

/// Wait until this child ends its work: its name, its status and its report.
pub(super) async fn wait_for_end(
    mut events: Receiver<BusEvent>,
    child: &str,
) -> Option<(String, String, Option<String>)> {
    loop {
        match events.recv().await {
            Ok(BusEvent::SwarmChildEnded {
                session_id,
                name,
                status,
                report,
            }) if session_id == child => return Some((name, status, report)),
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return None,
        }
    }
}

/// Wait for the child a command started, and bring its report to the session.
///
/// The user asked for it, not the agent, so it starts no turn: the user reads the
/// report, and the agent has it when the user answers.
pub(super) async fn report_back(events: Receiver<BusEvent>, session_id: String, child: String, title: &'static str) {
    let Some((name, status, report)) = wait_for_end(events, &child).await else {
        return;
    };
    let outcome = if status == "ready" { "finished" } else { status.as_str() };
    let summary = format!("{title} by {name} ({child}) {outcome}");
    let report = report.unwrap_or_else(|| "It gave no report.".to_string());
    Bus::global().publish(BusEvent::SwarmAwaitCompleted(SwarmAwaitCompleted {
        session_id,
        completed: status == "ready",
        notification: format!("{summary}\n\n{report}"),
        summary,
        notify: true,
        wake: false,
    }));
}
