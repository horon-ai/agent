//! Herdr Core consumes OSC 7501. The original Herdr pane API instead infers
//! completion from a transition to idle and delivers its own notifications.

use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use horon_agent_sdk::{Transport, UnixTransport};
use serde_json::json;

use crate::progress::{Kind, State};

#[derive(Debug, Clone)]
pub(crate) enum Host {
    Core,
    Pane { socket: String, id: String },
}

impl Host {
    pub(crate) fn detect(env: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let read = |key| env(key).filter(|s| !s.trim().is_empty());
        if read("TERM").as_deref() == Some("dumb") {
            return None;
        }
        if read("HC_TERMINAL_ID").is_some() {
            return Some(Self::Core);
        }
        if read("HERDR_ENV")? != "1" {
            return None;
        }
        Some(Self::Pane {
            socket: read("HERDR_SOCKET_PATH")?,
            id: read("HERDR_PANE_ID")?,
        })
    }
}

// Only constant labels cross the socket. Never include a prompt or an error body.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Report(&'static str, Option<&'static str>);

impl From<State> for Report {
    fn from(state: State) -> Self {
        match state {
            State::Idle | State::Done => Self("idle", None),
            State::Working => Self("working", None),
            State::Blocked(Kind::Permission) => Self("blocked", Some("Approval required")),
            State::Blocked(Kind::Question) => Self("blocked", Some("Question pending")),
            State::Error => Self("blocked", Some("Turn failed")),
        }
    }
}

/// A bounded queue keeps socket latency off the render thread. Closing the
/// sender drains queued transitions before the worker releases this source.
pub(crate) struct Reporter {
    sender: Option<SyncSender<Option<Report>>>,
    finished: Receiver<()>,
    last: Option<Report>,
}

impl Reporter {
    pub(crate) fn new(host: Host) -> Option<Self> {
        let Host::Pane { socket, id } = host else { return None };
        let (sender, queue) = mpsc::sync_channel::<Option<Report>>(16);
        let (done, finished) = mpsc::channel();
        std::thread::Builder::new()
            .name("herdr-status".into())
            .spawn(move || {
                let mut active = false;
                let mut seq = 0_u64;
                let mut send = |report| {
                    // Herdr discards out-of-order reports arriving on separate connections.
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                    seq = (seq + 1).max(now.as_micros() as u64);
                    let line = request(&id, seq, report);
                    write_request(&socket, &line);
                };
                for report in queue {
                    active = report.is_some();
                    send(report);
                }
                if active {
                    send(None);
                }
                let _ = done.send(());
            })
            .ok()?;
        Some(Self {
            sender: Some(sender),
            finished,
            last: None,
        })
    }

    pub(crate) fn sync(&mut self, state: Option<State>) {
        let next = state.map(Report::from);
        if next != self.last
            && let Some(sender) = &self.sender
            && sender.try_send(next).is_ok()
        {
            self.last = next;
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        self.sender.take();
        let _ = self.finished.recv_timeout(Duration::from_millis(200));
    }
}

fn request(id: &str, seq: u64, report: Option<Report>) -> String {
    let mut params = json!({ "pane_id": id, "source": "custom:horon", "agent": "horon", "seq": seq });
    let method = if let Some(Report(state, message)) = report {
        params["state"] = json!(state);
        if let Some(message) = message {
            params["message"] = json!(message);
        }
        "pane.report_agent"
    } else {
        "pane.release_agent"
    };
    let frame = json!({ "id": format!("horon:{seq}"), "method": method, "params": params });
    format!("{frame}\n")
}

fn write_request(socket: &str, line: &str) {
    // Herdr supplies a literal pipe name. The SDK's Windows transport hashes
    // logical Horon paths, so it cannot address a third-party pipe by name.
    if std::env::consts::FAMILY == "windows" {
        if !socket.contains(['/', '\\', ':'])
            && let Ok(mut pipe) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(format!(r"\\.\pipe\{socket}"))
        {
            let _ = pipe.write_all(line.as_bytes());
        }
    } else if let Ok(stream) = UnixTransport::connect(Path::new(socket))
        && let Ok((_reader, mut writer)) = Box::new(stream).split()
    {
        let _ = writer.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn herdr_pane_reports_completion_and_attention_then_releases_its_source() {
        let frame = |state: Option<State>| {
            let line = request("w1:p1", 42, state.map(Report::from));
            serde_json::from_str::<serde_json::Value>(line.strip_suffix('\n').unwrap()).unwrap()
        };
        assert_eq!(
            frame(Some(State::Working)),
            json!({
                "id":"horon:42", "method":"pane.report_agent",
                "params":{"pane_id":"w1:p1", "source":"custom:horon", "agent":"horon", "seq":42, "state":"working"}
            })
        );
        for state in [State::Done, State::Idle] {
            assert_eq!(frame(Some(state))["params"]["state"], "idle");
        }
        for (state, message) in [
            (State::Error, "Turn failed"),
            (State::Blocked(Kind::Question), "Question pending"),
            (State::Blocked(Kind::Permission), "Approval required"),
        ] {
            let params = &frame(Some(state))["params"];
            assert_eq!(params["state"], "blocked");
            assert_eq!(params["message"], message);
        }
        assert_eq!(
            frame(None),
            json!({
                "id":"horon:42", "method":"pane.release_agent",
                "params":{"pane_id":"w1:p1", "source":"custom:horon", "agent":"horon", "seq":42}
            })
        );
    }
}
