//! The browser's process, and the two ways to talk to it.

use anyhow::{Context as _, Result, bail};
use futures::{SinkExt as _, StreamExt as _};
use horon_agent_platform::process as platform;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{connect_async_with_config, tungstenite};

/// How long a browser may take to say where it listens.
const START: Duration = Duration::from_secs(30);
const PROFILE: &str = "horon-browser-";

/// Quiet, alone and the same everywhere: no first-run pages, no accounts, no
/// background traffic, and no question to the system's key store.
const ARGUMENTS: [&str; 16] = [
    "--no-first-run",
    "--no-default-browser-check",
    "--no-service-autorun",
    "--disable-background-networking",
    "--disable-back-forward-cache",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-dev-shm-usage",
    "--disable-extensions",
    "--disable-search-engine-choice-screen",
    "--disable-sync",
    "--disable-features=Translate,MediaRouter,OptimizationHints",
    "--metrics-recording-only",
    "--mute-audio",
    "--password-store=basic",
    "--use-mock-keychain",
];

/// Who hears what the browser says.
pub(crate) trait Listener: Send + Sync + 'static {
    fn receive(&self, message: &Value);
    /// A line of its own log.
    fn note(&self, line: &str);
    fn close(&self, why: &str);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wire {
    /// Two pipes. Nothing else on the machine can reach the browser, and it ends
    /// with this process however that ends.
    Pipe,
    /// A port of this machine, where a program cannot be handed extra pipes.
    Socket,
}

impl Wire {
    pub(crate) fn here() -> Self {
        if platform::supports_process_replacement() {
            Self::Pipe
        } else {
            Self::Socket
        }
    }
}

pub(crate) struct Process {
    pub(crate) pid: u32,
    child: Child,
    /// Ends the browser with this process where the wire does not.
    pub(crate) _bound: Option<Box<dyn Send + Sync>>,
    /// Deleted last, when the browser no longer writes to it.
    _profile: TempDir,
}

impl Process {
    /// Whether it ended by itself in time.
    pub(crate) async fn ended(&mut self, limit: Duration) -> bool {
        let ended = tokio::time::timeout(limit, self.child.wait()).await;
        let ended = matches!(ended, Ok(Ok(_)));
        if ended {
            // The number may soon belong to another process.
            self.pid = 0;
        }
        ended
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Pid zero would name this process's own group.
        if self.pid != 0 {
            platform::kill_process_group(self.pid);
        }
    }
}

/// Start `program` and connect. Messages go to the browser through the sender.
pub(crate) async fn start(
    program: &Path,
    visible: bool,
    listener: Arc<dyn Listener>,
) -> Result<(Process, mpsc::UnboundedSender<String>)> {
    let wire = Wire::here();
    let profile = profile(&*listener).context("cannot make a folder for the browser's profile")?;
    let mut command = match wire {
        Wire::Pipe => {
            // The browser reads file 3 and writes file 4, which a shell can set
            // up from the two pipes every child has.
            let mut shell = Command::new("/bin/sh");
            shell
                .args(["-c", r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >&2"#])
                .arg(program);
            shell.arg("--remote-debugging-pipe");
            shell
        }
        Wire::Socket => {
            let mut command = Command::new(program);
            command.arg("--remote-debugging-port=0");
            command
        }
    };
    command.args(ARGUMENTS);
    if !visible {
        command.arg("--headless=new");
    }
    let mut folder = std::ffi::OsString::from("--user-data-dir=");
    folder.push(profile.path().join("profile"));
    command.arg(folder).arg("about:blank").current_dir(profile.path());
    platform::isolate_process_group(&mut command);
    let mut child = tokio::process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("cannot start {}", program.display()))?;
    let pid = child.id().unwrap_or(0);
    let (stdin, stdout) = child
        .stdin
        .take()
        .zip(child.stdout.take())
        .context("the browser has no pipes")?;
    let stderr = child.stderr.take().context("the browser has no log")?;
    let bound = match wire {
        Wire::Pipe => None,
        Wire::Socket => {
            let bound = platform::end_with_this_process(pid);
            Some(bound.context("cannot make the browser end together with the agent")?)
        }
    };
    let process = Process {
        pid,
        child,
        _bound: bound,
        _profile: profile,
    };

    let (address, listening) = oneshot::channel();
    let log = tokio::spawn(read_log(stderr, Arc::clone(&listener), address));
    let (writer, outbox) = mpsc::unbounded_channel();
    match wire {
        Wire::Pipe => {
            tokio::spawn(write_pipe(stdin, outbox));
            tokio::spawn(async move {
                let why = read_pipe(stdout, &*listener).await;
                // Its last words say why it left.
                if tokio::time::timeout(Duration::from_millis(500), log).await.is_err() {
                    listener.note("its log was still open");
                }
                listener.close(&why);
            });
        }
        Wire::Socket => {
            let address = match tokio::time::timeout(START, listening).await {
                Ok(Ok(address)) => address,
                Ok(Err(_)) => bail!("it ended at once"),
                Err(_) => bail!("it did not say where it listens"),
            };
            // A picture of a long page is one large message.
            let config = WebSocketConfig {
                max_message_size: None,
                max_frame_size: None,
                ..WebSocketConfig::default()
            };
            let (socket, _) = connect_async_with_config(address, Some(config), true).await?;
            let (mut sink, mut stream) = socket.split();
            let mut outbox: mpsc::UnboundedReceiver<String> = outbox;
            tokio::spawn(async move {
                while let Some(message) = outbox.recv().await {
                    if sink.send(tungstenite::Message::Text(message)).await.is_err() {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                let why = loop {
                    match stream.next().await {
                        Some(Ok(tungstenite::Message::Text(text))) => hear(text.as_bytes(), &*listener),
                        Some(Ok(tungstenite::Message::Close(_))) | None => break "it ended".to_string(),
                        Some(Ok(_)) => {}
                        Some(Err(error)) => break error.to_string(),
                    }
                };
                listener.close(&why);
            });
        }
    }
    Ok((process, writer))
}

/// A private folder, after sweeping up those of agents that died.
fn profile(listener: &dyn Listener) -> std::io::Result<TempDir> {
    for entry in std::fs::read_dir(std::env::temp_dir())?.flatten() {
        let name = entry.file_name();
        let owner = name
            .to_str()
            .and_then(|name| name.strip_prefix(PROFILE)?.split_once('-'));
        let Some(Ok(owner)) = owner.map(|(owner, _)| owner.parse::<u32>()) else {
            continue;
        };
        if !horon_agent_platform::is_process_running(owner)
            && let Err(error) = std::fs::remove_dir_all(entry.path())
        {
            listener.note(&format!("the old profile {} stays: {error}", entry.path().display()));
        }
    }
    let folder = tempfile::Builder::new()
        .prefix(&format!("{PROFILE}{}-", std::process::id()))
        .tempdir()?;
    horon_agent_platform::fs::create_private_dir(&folder.path().join("profile"))?;
    Ok(folder)
}

fn hear(message: &[u8], listener: &dyn Listener) {
    match serde_json::from_slice(message) {
        Ok(message) => listener.receive(&message),
        Err(error) => listener.note(&format!("it sent something that is not JSON: {error}")),
    }
}

async fn write_pipe(mut pipe: ChildStdin, mut outbox: mpsc::UnboundedReceiver<String>) {
    while let Some(message) = outbox.recv().await {
        let mut bytes = message.into_bytes();
        bytes.push(0);
        if pipe.write_all(&bytes).await.is_err() {
            return;
        }
    }
}

async fn read_pipe(pipe: ChildStdout, listener: &dyn Listener) -> String {
    let mut pipe = BufReader::new(pipe);
    let mut message = Vec::new();
    loop {
        message.clear();
        match pipe.read_until(0, &mut message).await {
            Ok(_) if message.last() == Some(&0) => {
                message.pop();
                hear(&message, listener);
            }
            Ok(_) => return "it ended".to_string(),
            Err(error) => return error.to_string(),
        }
    }
}

/// Read the log to its end, or the browser would stop at a full pipe. `address`
/// gets the socket it says it listens on.
async fn read_log(log: ChildStderr, listener: Arc<dyn Listener>, address: oneshot::Sender<String>) {
    let mut address = Some(address);
    let mut log = BufReader::new(log);
    let mut line = Vec::new();
    loop {
        line.clear();
        match log.read_until(b'\n', &mut line).await {
            Ok(1..) => {}
            Ok(0) | Err(_) => return,
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        match text.strip_prefix("DevTools listening on ") {
            Some(socket) => {
                if let Some(address) = address.take()
                    && address.send(socket.to_string()).is_err()
                {
                    listener.note("it listened too late");
                }
            }
            None if !text.is_empty() => listener.note(text),
            None => {}
        }
    }
}
