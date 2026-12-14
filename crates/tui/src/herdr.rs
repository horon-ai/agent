//! Herdr Core consumes OSC 7501. The original Herdr pane API instead infers
//! completion from a transition to idle and delivers its own notifications.

use std::io::{BufRead, BufReader, Read, Write};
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
    sender: SyncSender<Option<State>>,
    finished: Receiver<bool>,
    last: Option<Report>,
}

impl Reporter {
    pub(crate) fn new(socket: String, id: String) -> std::io::Result<Self> {
        let (sender, queue) = mpsc::sync_channel(16);
        let (done, finished) = mpsc::channel();
        std::thread::Builder::new().name("herdr-status".into()).spawn(move || {
            let released = deliver(queue, |report| write_request(&socket, &report), &id);
            // A late failure can no longer be surfaced through Signals::clear.
            if done.send(released).is_err() && !released {
                eprintln!("horon-tui: Herdr pane release failed after the exit deadline");
            }
        })?;
        Ok(Self {
            sender,
            finished,
            last: None,
        })
    }

    pub(crate) fn sync(&mut self, state: Option<State>) {
        let next = state.map(Report::from);
        if next != self.last && self.sender.try_send(state).is_ok() {
            self.last = next;
        }
    }

    pub(crate) fn finish(self) -> std::io::Result<()> {
        drop(self.sender);
        match self.finished.recv_timeout(Duration::from_millis(200)) {
            Ok(true) => Ok(()),
            Ok(false) => Err(std::io::Error::other("could not release Herdr pane status")),
            Err(error) => Err(std::io::Error::other(format!("Herdr status worker: {error}"))),
        }
    }
}

// Retry only the latest state after a failed write. A new turn or an opt-out
// supersedes a pending retry immediately, even during the longest backoff.
fn deliver(queue: Receiver<Option<State>>, mut write: impl FnMut(String) -> bool, id: &str) -> bool {
    let mut seq = 0_u64;
    let mut send = |report| {
        seq += 1;
        if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
            seq = seq.max(now.as_micros() as u64);
        }
        write(request(id, seq, report))
    };
    let mut active = false;
    let mut pending = queue.recv();
    let mut delay = Duration::from_millis(50);
    while let Ok(state) = pending {
        // Herdr marks working/blocked -> idle as done. A cancellation or
        // dismissal must start a fresh idle record without a completion alert.
        if active && state == Some(State::Idle) && send(None) {
            active = false;
        }
        let reset_pending = active && state == Some(State::Idle);
        if !reset_pending && send(state.map(Report::from)) {
            active = state.is_some();
            delay = Duration::from_millis(50);
            pending = queue.recv();
        } else {
            match queue.recv_timeout(delay) {
                Ok(next) => pending = Ok(next),
                Err(mpsc::RecvTimeoutError::Timeout) => delay = (delay * 2).min(Duration::from_secs(2)),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    if active && !send(None) {
        std::thread::sleep(Duration::from_millis(50));
        return send(None);
    }
    true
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

// Each request uses a fresh connection. Wait for Herdr to apply the change
// before opening the next one, especially release followed by idle on cancel.
fn acknowledged(reader: impl Read) -> bool {
    let mut line = String::new();
    BufReader::new(reader.take(4096)).read_line(&mut line).is_ok()
        && line.ends_with('\n')
        && serde_json::from_str::<serde_json::Value>(&line).is_ok_and(|reply| reply["result"]["type"] == "ok")
}

fn write_request(socket: &str, line: &str) -> bool {
    // Herdr supplies a literal pipe name. The SDK's Windows transport hashes
    // logical Horon paths, so it cannot address a third-party pipe by name.
    if std::env::consts::FAMILY == "windows" {
        if !socket.contains(['/', '\\', ':'])
            && let Ok(mut pipe) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(format!(r"\\.\pipe\{socket}"))
        {
            return pipe.write_all(line.as_bytes()).is_ok() && acknowledged(pipe);
        }
    } else if let Ok(stream) = UnixTransport::connect(Path::new(socket))
        && let Ok((reader, mut writer)) = Box::new(stream).split()
    {
        return writer.write_all(line.as_bytes()).is_ok() && acknowledged(reader);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn herdr_requires_a_complete_success_response_before_advancing() {
        assert!(acknowledged(
            &b"{\"id\":\"horon:42\",\"result\":{\"type\":\"ok\"}}\n"[..]
        ));
        assert!(!acknowledged(&b"{\"error\":{\"code\":\"pane_not_found\"}}\n"[..]));
        assert!(!acknowledged(&b"{\"result\":{\"type\":\"ok\"}}"[..]));
    }

    #[test]
    fn herdr_retries_failed_writes_and_resets_cancel_without_completion() {
        let (sender, queue) = mpsc::sync_channel(4);
        let (events, observed) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut offline = true;
            let mut fail_release = false;
            deliver(
                queue,
                |line| {
                    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let state = frame["params"]["state"].as_str().unwrap_or("release");
                    if offline {
                        offline = false;
                        return false;
                    }
                    if state == "idle" {
                        fail_release = true;
                    } else if state == "release" && fail_release {
                        fail_release = false;
                        return false;
                    }
                    events.send(state.to_owned()).is_ok()
                },
                "w1:p1",
            )
        });
        let read = || observed.recv_timeout(Duration::from_secs(3)).unwrap();
        sender.send(Some(State::Working)).unwrap();
        assert_eq!(read(), "working");
        sender.send(Some(State::Idle)).unwrap();
        assert_eq!(read(), "release");
        assert_eq!(read(), "idle");
        sender.send(None).unwrap();
        assert_eq!(read(), "release");
        drop(sender);
        assert!(worker.join().unwrap());
        assert!(observed.try_recv().is_err());
    }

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
