use super::{connect_socket, debug_socket_path, socket_path};
use crate::protocol::{PackageControlRequest, Request, ServerEvent};
use crate::transport::{ReadHalf, WriteHalf};
use anyhow::Result;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Client for connecting to a running server
pub struct Client {
    reader: BufReader<ReadHalf>,
    writer: WriteHalf,
    next_id: u64,
}

impl Client {
    pub async fn connect() -> Result<Self> {
        Self::connect_with_path(socket_path()).await
    }

    pub async fn connect_with_path(path: PathBuf) -> Result<Self> {
        let stream = connect_socket(&path).await?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        })
    }

    pub async fn connect_debug() -> Result<Self> {
        Self::connect_debug_with_path(debug_socket_path()).await
    }

    pub async fn connect_debug_with_path(path: PathBuf) -> Result<Self> {
        let stream = connect_socket(&path).await?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        })
    }

    /// Send a message and return immediately (events come via read_event)
    pub async fn send_message(&mut self, content: &str) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::Message {
            id,
            content: content.to_string(),
            images: vec![],
            system_reminder: None,
            active_skill: None,
            no_reply: false,
            expected_run_id: None,
        };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(id)
    }

    /// Subscribe to events
    pub async fn subscribe(&mut self) -> Result<u64> {
        self.subscribe_with_info(None, None, false, false).await
    }

    pub async fn subscribe_with_info(
        &mut self,
        working_dir: Option<String>,
        target_session_id: Option<String>,
        client_has_local_history: bool,
        allow_session_takeover: bool,
    ) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let working_dir = match working_dir {
            Some(working_dir) => working_dir,
            None => std::env::current_dir()?.to_string_lossy().into_owned(),
        };

        let request = Request::Subscribe {
            system_prompt: None,
            supports_user_response: false,
            supports_ask_requests: false,
            supports_permission_requests: false,
            id,
            working_dir: Some(working_dir),
            target_session_id,
            client_instance_id: None,
            client_has_local_history,
            allow_session_takeover,
            crash_on_disconnect: false,
            continue_on_disconnect: false,
            terminal_env: crate::terminal_launch::snapshot_client_terminal_env(),
            acp: None,
            history_message_ids: false,
            a2ui: None,
            fresh_session: false,
            memory_protocol_mode: None,
        };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(id)
    }

    /// Read the next event from the server
    pub async fn read_event(&mut self) -> Result<ServerEvent> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await?;
        if n == 0 {
            anyhow::bail!("Server disconnected");
        }
        let event: ServerEvent = serde_json::from_str(&line)?;
        Ok(event)
    }

    pub async fn ping(&mut self) -> Result<bool> {
        Ok(self.pong().await?.is_some())
    }

    /// Check for `idle_reload_v1` on the connection that will carry the reload.
    /// Without that capability the daemon may silently ignore `when_idle`.
    pub async fn supports_idle_reload(&mut self) -> Result<bool> {
        Ok(self.pong().await?.is_some_and(|(capabilities, _)| {
            capabilities
                .iter()
                .any(|cap| cap == super::reload_when_idle::CAPABILITY)
        }))
    }

    /// The Horon home the daemon serves; `None` when it is too old to say.
    pub async fn daemon_home(&mut self) -> Result<Option<PathBuf>> {
        Ok(self.pong().await?.and_then(|(_, home)| home).map(PathBuf::from))
    }

    /// The capabilities and the home in the answer to a ping.
    async fn pong(&mut self) -> Result<Option<(Vec<String>, Option<String>)>> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::Ping { id };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;

        loop {
            match self.read_event().await? {
                ServerEvent::Pong {
                    id: pong_id,
                    capabilities,
                    home,
                    ..
                } if pong_id == id => return Ok(Some((capabilities, home))),
                ServerEvent::Ack { id: ack_id } if ack_id == id => continue,
                _ => return Ok(None),
            }
        }
    }

    pub async fn clear(&mut self) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::Clear { id };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(())
    }

    pub async fn get_history(&mut self) -> Result<Vec<crate::protocol::HistoryMessage>> {
        let event = self.get_history_event().await?;
        match event {
            ServerEvent::History(history) => Ok(history.messages),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn get_history_event(&mut self) -> Result<ServerEvent> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::GetHistory { id };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        for _ in 0..10 {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).await?;
            if n == 0 {
                anyhow::bail!("Server disconnected");
            }
            let event: ServerEvent = serde_json::from_str(&line)?;
            match event {
                ServerEvent::Ack { .. } => continue,
                _ => return Ok(event),
            }
        }

        Ok(ServerEvent::Error {
            id,
            message: "History response not received".to_string(),
            retry_after_secs: None,
        })
    }

    pub async fn resume_session(&mut self, session_id: &str) -> Result<u64> {
        self.resume_session_with_options(session_id, false, false).await
    }

    pub async fn resume_session_with_options(
        &mut self,
        session_id: &str,
        client_has_local_history: bool,
        allow_session_takeover: bool,
    ) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::ResumeSession {
            id,
            session_id: session_id.to_string(),
            client_instance_id: None,
            client_has_local_history,
            allow_session_takeover,
        };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(id)
    }

    pub async fn notify_session(&mut self, session_id: &str, message: &str, only_if_idle: bool) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::NotifySession {
            id,
            session_id: session_id.to_string(),
            message: message.to_string(),
            only_if_idle,
        };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(id)
    }

    /// Permanently delete one session through the daemon.
    ///
    /// `DeleteSession` is a lightweight control request: the daemon acks, then
    /// answers `Done` or `Error` on a one-shot connection, so no Subscribe is
    /// needed and the reply is the whole contract. The daemon refuses a session
    /// that is loaded, streaming or attached, and its message is passed through
    /// unchanged because it names which of the three stopped the delete.
    pub async fn delete_session(&mut self, session_id: &str) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::DeleteSession {
            id,
            session_id: session_id.to_string(),
            confirm: true,
        };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;

        loop {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).await?;
            if n == 0 {
                anyhow::bail!("Server disconnected before answering delete_session");
            }
            let event: ServerEvent = serde_json::from_str(&line)?;
            match event {
                ServerEvent::Ack { id: ack_id } if ack_id == id => continue,
                ServerEvent::Done { id: done_id } if done_id == id => return Ok(()),
                ServerEvent::Error {
                    id: error_id, message, ..
                } if error_id == id => anyhow::bail!("{message}"),
                // An unrelated frame on a one-shot connection is not a reply to
                // this request; keep reading rather than misreport it as one.
                _ => continue,
            }
        }
    }

    /// Request a graceful, conditional reload: when `force` is false the server
    /// only reloads if it has a strictly-newer reload candidate binary. Used by
    /// `horon-agent server reload` so an upgrade is picked up without risking a
    /// downgrade. Returns the request id so callers can correlate events.
    pub async fn reload_with_force(&mut self, force: bool) -> Result<u64> {
        self.reload_with_options(force, false).await
    }

    /// [`Self::reload_with_force`], optionally deferred until clients and
    /// work have left. Check [`Self::supports_idle_reload`] on older servers.
    pub async fn reload_with_options(&mut self, force: bool, when_idle: bool) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::Reload { id, force, when_idle };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(id)
    }

    pub async fn reload(&mut self) -> Result<u64> {
        self.reload_with_force(true).await
    }

    /// Apply one package-management operation to the daemon's catalog.
    ///
    /// The daemon owns the catalog while it runs, so this is the only path a
    /// management command may take when one is reachable. The capability probe
    /// comes first: a daemon that predates package management answers an
    /// unknown request with an uncorrelated error, which a caller could not
    /// tell apart from "the operation was not applied".
    ///
    /// The reply is the published generation. A caller that never receives it
    /// must not retry blind: the operation may already have been applied.
    pub async fn package_control(&mut self, request: PackageControlRequest) -> Result<ServerEvent> {
        let probe = self.next_id;
        self.next_id += 1;
        self.write_request(&Request::Ping { id: probe }).await?;
        loop {
            match self.read_event().await? {
                ServerEvent::Pong { id, capabilities, .. } if id == probe => {
                    if !capabilities.iter().any(|capability| capability == "package_control") {
                        anyhow::bail!(
                            "the running daemon does not manage packages; restart it to pick up this build, or stop it to manage the catalog offline"
                        );
                    }
                    break;
                }
                ServerEvent::Pong { .. } => continue,
                other => anyhow::bail!("unexpected reply while probing the daemon: {other:?}"),
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.write_request(&Request::PackageControl {
            id,
            operation_id: request.operation_id,
            operation: request.operation,
        })
        .await?;
        loop {
            match self.read_event().await? {
                event
                @ (ServerEvent::PackageControlResult { id: reply, .. } | ServerEvent::Error { id: reply, .. })
                    if reply == id =>
                {
                    return Ok(event);
                }
                ServerEvent::Ack { id: ack } if ack == id => continue,
                other => anyhow::bail!("unexpected reply to package management: {other:?}"),
            }
        }
    }

    async fn write_request(&mut self, request: &Request) -> Result<()> {
        let json = serde_json::to_string(request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(())
    }

    pub async fn debug_command(&mut self, command: &str, session_id: Option<&str>) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;

        let request = Request::DebugCommand {
            id,
            command: command.to_string(),
            session_id: session_id.map(|s| s.to_string()),
        };
        let json = serde_json::to_string(&request)? + "\n";
        self.writer.write_all(json.as_bytes()).await?;
        Ok(id)
    }
}
