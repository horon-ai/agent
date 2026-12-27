//! The bridge's connection to the daemon for one API client.
//!
//! A connection that has not attached to a session serves one request: the
//! daemon answers a control request, or refuses a stateful one, and closes. An
//! API client sends as many such requests as it likes, so the bridge dials
//! again behind it and only a daemon that is really gone ends the client.

use crate::write_json_line_bounded;
use crate::writer::CloseOutcome;
use horon_agent_transport::{ReadHalf, Stream, WriteHalf};
use serde_json::Value;
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::BufReader;

/// Longest a client's `hello` waits for a daemon that is being started.
const START_DEADLINE: Duration = Duration::from_secs(30);

pub(crate) type DaemonStarter = Box<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send + Sync>;

static DAEMON_STARTER: OnceLock<DaemonStarter> = OnceLock::new();

/// Let the bridge start a daemon that stopped behind it when the next client
/// says hello. The process that hosts the bridge knows how to start one and
/// calls this once; without it such a client is refused.
pub fn register_daemon_starter(starter: DaemonStarter) {
    if DAEMON_STARTER.set(starter).is_err() {
        eprintln!("harness API bridge: a daemon starter is already registered");
    }
}

/// Connect to the daemon, starting it first when nothing listens.
pub(crate) async fn dial(socket: &Path) -> std::io::Result<Stream> {
    dial_or_start(socket, DAEMON_STARTER.get()).await
}

pub(crate) async fn dial_or_start(socket: &Path, starter: Option<&DaemonStarter>) -> std::io::Result<Stream> {
    let refused = match Stream::connect(socket).await {
        Ok(stream) => return Ok(stream),
        Err(error) => error,
    };
    let Some(starter) = starter else {
        return Err(refused);
    };
    match tokio::time::timeout(START_DEADLINE, starter()).await {
        Ok(Ok(())) => Stream::connect(socket).await,
        Ok(Err(error)) => Err(std::io::Error::new(
            refused.kind(),
            format!("{refused}; starting it failed: {error:#}"),
        )),
        Err(_) => Err(std::io::Error::new(
            refused.kind(),
            format!("{refused}; starting it took longer than {}s", START_DEADLINE.as_secs()),
        )),
    }
}

/// One frame written before a session was attached.
struct Sent {
    /// The API request it belongs to; one request can take several frames.
    request: u64,
    frame: Value,
}

impl Sent {
    fn id(&self) -> Option<u64> {
        self.frame["id"].as_u64()
    }
}

pub(crate) struct DaemonLink {
    socket: PathBuf,
    pub(crate) reader: BufReader<ReadHalf>,
    writer: WriteHalf,
    write_deadline: Duration,
    /// The API request whose frames are being written.
    request: u64,
    /// Frames of the latest answered request and of the ones after it.
    sent: VecDeque<Sent>,
    /// The latest request the daemon answered on this connection.
    answered: Option<u64>,
}

impl DaemonLink {
    pub(crate) fn new(stream: Stream, socket: PathBuf, write_deadline: Duration) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            socket,
            reader: BufReader::new(reader),
            writer,
            write_deadline,
            request: 0,
            sent: VecDeque::new(),
            answered: None,
        }
    }

    /// The frames sent from here on belong to the next API request.
    pub(crate) fn begin_request(&mut self) {
        self.request += 1;
    }

    /// Write one frame. The daemon is a local peer that always reads, but an
    /// open socket with a wedged process behind it must not park the caller, so
    /// the client's write deadline bounds this write too and its expiry ends
    /// the connection with a named outcome.
    pub(crate) async fn send(&mut self, frame: Value, attached: bool) -> Result<(), CloseOutcome> {
        let written = write_json_line_bounded(&mut self.writer, &frame, self.write_deadline).await;
        if attached {
            self.sent.clear();
            return written;
        }
        self.sent.push_back(Sent {
            request: self.request,
            frame,
        });
        match written {
            // The daemon closed, usually after an answer that is still to be
            // read. The end of its stream decides: it dials again and sends
            // this frame there, or ends the client.
            Err(CloseOutcome::WriteFailed) => Ok(()),
            written => written,
        }
    }

    /// Note which request a daemon event answers.
    pub(crate) fn observe(&mut self, event: &Value, attached: bool) {
        if attached {
            self.sent.clear();
            return;
        }
        let id = event["id"].as_u64();
        let Some(request) = self
            .sent
            .iter()
            .find(|sent| id.is_some() && sent.id() == id)
            .map(|sent| sent.request)
        else {
            return;
        };
        self.answered = Some(request);
        self.sent.retain(|sent| sent.request >= request);
    }

    /// The daemon ids of the request it answered last, or nothing when this
    /// connection never got an answer.
    pub(crate) fn answered_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.sent
            .iter()
            .filter(|sent| Some(sent.request) == self.answered)
            .filter_map(Sent::id)
    }

    /// Replace a connection that the daemon closed after answering on it, and
    /// send what it had not read. `false` when it closed without an answer:
    /// then the close is not the end of a control request.
    pub(crate) async fn redial(&mut self) -> std::io::Result<bool> {
        let Some(answered) = self.answered.take() else {
            return Ok(false);
        };
        let (reader, writer) = Stream::connect(&self.socket).await?.into_split();
        self.reader = BufReader::new(reader);
        self.writer = writer;
        self.sent.retain(|sent| sent.request > answered);
        for sent in &self.sent {
            match write_json_line_bounded(&mut self.writer, &sent.frame, self.write_deadline).await {
                Ok(()) => {}
                // Answered and closed again before the rest was written.
                Err(CloseOutcome::WriteFailed) => break,
                Err(outcome) => return Err(std::io::Error::other(outcome.as_str())),
            }
        }
        Ok(true)
    }
}
