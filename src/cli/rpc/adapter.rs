//! The stdio JSONL RPC adapter.
//!
//! Reads one command per line from stdin, drives the daemon over its socket,
//! and writes one frame per line to stdout. While a prompt runs the same loop
//! keeps consuming stdin, so the host can steer, abort, or ask for state, and
//! forwards daemon events to stdout as the turn progresses. Stdin is read by its
//! own task because a read cancelled by `select!` would lose the bytes it had
//! already taken.
//!
//! Exactly one `prompt_result` and one `session_settled` end a prompt, whether
//! the turn completed, was aborted, or failed.
//!
//! The daemon can go away under a live host (a reload, a crash). That fails the
//! turn in flight, and the next command attaches the session again.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite};
use tokio::sync::mpsc;

use crate::protocol::{Request, ServerEvent};

use super::command::{self, Command, Kind};
use super::frame::{self, Emitter};
use super::link::{self, Daemon};
use super::mapper::Turn;
use super::state::SessionState;

/// How long a finished response waits for the usage the daemon reports next.
/// A provider that reports none must not delay `message_end` until the next
/// event, which can be the end of a long tool call.
const USAGE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// What ended a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Terminal {
    Completed,
    Aborted,
    Failed,
}

impl Terminal {
    fn status(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Aborted => "aborted",
            Self::Failed => "error",
        }
    }
}

struct PendingPrompt {
    command_id: Option<Value>,
    text: String,
    images: Vec<(String, String)>,
}

pub(super) struct Adapter {
    launch: link::Launch,
    pub(super) daemon: Daemon,
    pub(super) foreground: tokio::sync::mpsc::UnboundedReceiver<ServerEvent>,
    pub(super) out: Emitter<Box<dyn AsyncWrite + Unpin + Send>>,
    pub(super) state: SessionState,
    pub(super) prompt_in_flight: bool,
    pub(super) a2ui_negotiated: bool,
    pub(super) a2ui_capabilities: Option<command::A2uiCapabilities>,
    pub(super) recorded_turn_messages: Vec<Value>,
    pending_abort_prompt: Option<PendingPrompt>,
    /// Acknowledged replacements that will not run, each with why when it was
    /// not the host's own doing. They still owe the host a result.
    dropped_prompts: Vec<(Option<Value>, Option<String>)>,
    expecting_stale_interrupt_before_ack: bool,
    message_seq: u64,
    /// Commands read from stdin. A separate task owns stdin because a read
    /// cancelled by `select!` would lose the bytes it had already consumed.
    commands: mpsc::UnboundedReceiver<Inbound>,
}

/// What the turn loop is waiting on.
enum Next {
    Event(Option<ServerEvent>),
    Inbound(Option<Inbound>),
    UsageLate,
}

/// One line read from stdin, or the error that stopped the read.
enum Inbound {
    Line(Vec<u8>),
    Eof,
    Failed(String),
}

pub(super) type Input = Box<dyn AsyncBufRead + Unpin + Send>;

/// Run the adapter until stdin reaches EOF or the daemon connection ends.
pub(super) struct Start<'a> {
    pub(super) launch: link::Launch,
    pub(super) resume: Option<&'a str>,
    pub(super) plan_mode: bool,
    pub(super) out: Box<dyn AsyncWrite + Unpin + Send>,
    pub(super) input: Input,
}

pub(super) async fn run(start: Start<'_>) -> Result<()> {
    // Read before the daemon owns the session's writer, which hides the row.
    let session_name = match start.resume {
        Some(session_id) => stored_title(session_id).await,
        None => None,
    };
    let (daemon, history, foreground) = link::connect(&start.launch, start.resume, None).await?;
    let mut state = SessionState::from_history(&history);
    state.session_name = session_name;
    state.plan_mode = start.plan_mode;
    let commands = spawn_reader(start.input);
    let mut adapter = Adapter {
        launch: start.launch,
        daemon,
        foreground,
        out: Emitter::new(start.out),
        state,
        prompt_in_flight: false,
        a2ui_negotiated: false,
        a2ui_capabilities: None,
        recorded_turn_messages: Vec::new(),
        pending_abort_prompt: None,
        dropped_prompts: Vec::new(),
        expecting_stale_interrupt_before_ack: false,
        message_seq: 0,
        commands,
    };
    adapter.select_launch_model(start.resume).await?;
    adapter.announce().await?;
    adapter.serve().await
}

/// The title of a stored session, if its catalog row can be read.
async fn stored_title(session_id: &str) -> Option<String> {
    let id = session_id.to_string();
    let row = tokio::task::spawn_blocking(move || crate::cli::acp::catalog_info(&id))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|row| row);
    match row {
        Ok(row) => row.and_then(|row| row.title),
        Err(error) => {
            crate::logging::warn(&format!("rpc: no stored title for {session_id}: {error:#}"));
            None
        }
    }
}

/// Read stdin on its own task. A read cancelled mid-line loses the bytes it had
/// consumed, so the adapter must never race a read against anything else.
fn spawn_reader(mut input: Input) -> mpsc::UnboundedReceiver<Inbound> {
    let (sender, receiver) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let mut buffer = Vec::new();
            match input.read_until(b'\n', &mut buffer).await {
                Ok(0) => {
                    // The adapter is gone when this send fails; nothing is lost.
                    drop(sender.send(Inbound::Eof));
                    return;
                }
                Ok(_) => {
                    if sender.send(Inbound::Line(buffer)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    drop(sender.send(Inbound::Failed(error.to_string())));
                    return;
                }
            }
        }
    });
    receiver
}

/// The slash commands this adapter advertises. Horon's tools are model-side, so
/// the list is the set the adapter itself answers.
fn available_commands() -> Vec<Value> {
    vec![
        json!({
            "name": "compact",
            "source": "builtin",
            "description": "Compact the conversation context",
        }),
        json!({
            "name": "model",
            "source": "builtin",
            "description": "Switch the active model",
        }),
    ]
}

impl Adapter {
    /// The frames a host expects before it sends a command.
    async fn announce(&mut self) -> Result<()> {
        self.out.send(&frame::ready()).await?;
        // The host's startup handshake includes a widget request. This adapter
        // has no widget surface, so it acknowledges it with an empty widget
        // instead of leaving a host that waits for it stalled.
        self.out
            .send(&json!({
                "type": "extension_ui_request",
                "id": "widget-1",
                "method": "setWidget",
                "widgetKey": "horon",
                "widgetLines": [],
            }))
            .await?;
        self.out
            .send(&json!({
                "type": "available_commands_update",
                "commands": available_commands(),
            }))
            .await?;
        Ok(())
    }

    async fn serve(&mut self) -> Result<()> {
        while let Some(inbound) = self.commands.recv().await {
            match inbound {
                Inbound::Line(buffer) => self.handle_line(&buffer).await?,
                Inbound::Eof => return Ok(()),
                Inbound::Failed(error) => anyhow::bail!("stdin read failed: {error}"),
            }
        }
        Ok(())
    }

    async fn handle_line(&mut self, buffer: &[u8]) -> Result<()> {
        if buffer.len() > command::MAX_INBOUND_FRAME_BYTES {
            let error = format!(
                "inbound frame of {} bytes exceeds maxFrameBytes ({})",
                buffer.len(),
                command::MAX_INBOUND_FRAME_BYTES
            );
            let parsed = command::parse(&String::from_utf8_lossy(buffer));
            self.out
                .send(&frame::response_error(
                    parsed.as_ref().and_then(|command| command.id.as_ref()),
                    parsed.as_ref().map_or("unknown", |command| command.kind.name()),
                    &error,
                    Some("frame_too_large"),
                ))
                .await?;
            return Ok(());
        }
        let text = String::from_utf8_lossy(buffer);
        let Some(command) = command::parse(&text) else {
            return Ok(());
        };
        self.dispatch(&command).await
    }

    /// Give the session the model and profile this process was started with. A
    /// daemon that was already running knows neither.
    async fn select_launch_model(&mut self, resumed: Option<&str>) -> Result<()> {
        let spec = crate::cli::launch_overrides::session_model_spec(
            &self.launch.provider,
            self.launch.model.as_deref(),
            self.launch.provider_profile.as_deref(),
            || crate::cli::launch_overrides::stored_session_profile(resumed),
        )?;
        if let Some(spec) = spec {
            self.set_model(&spec)
                .await
                .with_context(|| format!("The session cannot use {spec}"))?;
        }
        Ok(())
    }

    /// Attach the session again when the daemon connection has ended.
    async fn ensure_connected(&mut self) -> Result<()> {
        // The connection's reader owns the only sender of this queue.
        if !self.foreground.is_closed() {
            return Ok(());
        }
        let (daemon, history, foreground) = link::connect(
            &self.launch,
            Some(&self.state.session_id),
            self.a2ui_capabilities.as_ref(),
        )
        .await
        .with_context(|| format!("{} and could not be reached again", link::DISCONNECTED))?;
        // The daemon answers an id it does not know with a new session. That is
        // right only for a session that never stored a message.
        let is_new = history.session_id != self.state.session_id;
        if is_new && self.state.message_count > 0 {
            anyhow::bail!(
                "{} and session {} could not be attached again",
                link::DISCONNECTED,
                self.state.session_id
            );
        }
        let mut state = SessionState::from_history(&history);
        state.session_name = self.state.session_name.take();
        state.plan_mode = self.state.plan_mode;
        self.state = state;
        self.daemon = daemon;
        self.foreground = foreground;
        self.expecting_stale_interrupt_before_ack = false;
        if is_new {
            self.select_launch_model(None).await?;
        }
        Ok(())
    }

    async fn dispatch(&mut self, command: &Command) -> Result<()> {
        if let Err(error) = self.ensure_connected().await {
            self.fail(command, &format!("{error:#}"), Some("daemon_unavailable"))
                .await?;
            return Err(error);
        }
        match &command.kind {
            Kind::Prompt => {
                let Some(text) = command.message() else {
                    return self
                        .fail(command, "prompt requires a message", Some("invalid_request"))
                        .await;
                };
                if self.prompt_in_flight {
                    return self
                        .fail(command, "Agent is already processing a prompt", Some("busy"))
                        .await;
                }
                let text = text.to_string();
                self.run_prompt(command, &text).await
            }
            Kind::NegotiateProtocol => self.handle_negotiate_protocol(command).await,
            Kind::A2uiEvent => self.handle_a2ui_event_idle(command).await,
            // Nothing is running, so there is nothing to abort.
            Kind::Abort => self.ok(command, None).await,
            Kind::Steer | Kind::FollowUp | Kind::AbortAndPrompt => {
                self.unsupported(command, "only valid while a prompt is running").await
            }
            Kind::NewSession => self.unsupported(command, "this adapter serves one session").await,
            Kind::GetState => {
                let data = self.state_frame();
                self.ok(command, Some(data)).await
            }
            Kind::GetAvailableModels => match self.available_models().await {
                Ok(data) => self.ok(command, Some(data)).await,
                Err(error) => {
                    self.fail(command, &error.to_string(), Some("model_catalog_unavailable"))
                        .await
                }
            },
            Kind::GetAvailableCommands => self.ok(command, Some(json!({"commands": available_commands()}))).await,
            Kind::GetSessionStats => match self.session_stats().await {
                Ok(data) => self.ok(command, Some(data)).await,
                Err(error) => {
                    self.fail(command, &error.to_string(), Some("history_unavailable"))
                        .await
                }
            },
            Kind::GetMessages => match self.messages_frame().await {
                Ok(data) => self.ok(command, Some(data)).await,
                Err(error) => {
                    self.fail(command, &error.to_string(), Some("history_unavailable"))
                        .await
                }
            },
            Kind::SetModel => {
                let Some(model) = command.string_field("modelId") else {
                    return self
                        .fail(command, "set_model requires modelId", Some("invalid_request"))
                        .await;
                };
                match self.set_model(model).await {
                    Ok(data) => self.ok(command, Some(data)).await,
                    Err(error) => self.fail(command, &error.to_string(), Some("model_unavailable")).await,
                }
            }
            Kind::SetThinkingLevel => {
                let Some(level) = command.string_field("level") else {
                    return self
                        .fail(command, "set_thinking_level requires level", Some("invalid_request"))
                        .await;
                };
                match self.set_thinking_level(level).await {
                    Ok(()) => self.ok(command, None).await,
                    Err(error) => self.fail(command, &error.to_string(), Some("effort_unavailable")).await,
                }
            }
            Kind::SetTodos => {
                let Some(phases) = command.raw.get("phases").filter(|phases| phases.is_array()) else {
                    return self
                        .fail(command, "set_todos requires a phases array", Some("invalid_request"))
                        .await;
                };
                match self.set_todos(phases) {
                    Ok(data) => self.ok(command, Some(data)).await,
                    Err(error) => self.fail(command, &error.to_string(), Some("todo_write_failed")).await,
                }
            }
            Kind::SetSessionName => {
                let Some(name) = command.string_field("name") else {
                    return self
                        .fail(command, "set_session_name requires name", Some("invalid_request"))
                        .await;
                };
                match self.set_session_name(name).await {
                    Ok(()) => self.ok(command, None).await,
                    Err(error) => self.fail(command, &error.to_string(), Some("rename_failed")).await,
                }
            }
            Kind::Compact => match self.compact().await {
                Ok(data) => self.ok(command, Some(data)).await,
                Err(error) => self.fail(command, &error.to_string(), Some("compaction_failed")).await,
            },
            Kind::Bash => {
                let Some(text) = command.string_field("command") else {
                    return self
                        .fail(command, "bash requires a command", Some("invalid_request"))
                        .await;
                };
                match self.run_bash(text).await {
                    Ok(data) => self.ok(command, Some(data)).await,
                    Err(error) => self.fail(command, &error.to_string(), Some("bash_failed")).await,
                }
            }
            Kind::AbortBash => self.unsupported(command, "no bash command is running").await,
            Kind::Unsupported(name) => {
                let error = format!("unsupported command: {name}");
                self.fail(command, &error, Some("unsupported_command")).await
            }
        }
    }

    async fn ok(&mut self, command: &Command, data: Option<Value>) -> Result<()> {
        let frame = frame::response_ok(command.id.as_ref(), command.kind.name(), data);
        self.out.send(&frame).await?;
        Ok(())
    }

    async fn fail(&mut self, command: &Command, error: &str, code: Option<&str>) -> Result<()> {
        let frame = frame::response_error(command.id.as_ref(), command.kind.name(), error, code);
        self.out.send(&frame).await?;
        Ok(())
    }

    async fn unsupported(&mut self, command: &Command, reason: &str) -> Result<()> {
        let error = format!("unsupported command: {} ({reason})", command.kind.name());
        self.fail(command, &error, Some("unsupported_command")).await
    }

    /// Drive one prompt to its terminal, then report it exactly once.
    async fn run_prompt(&mut self, command: &Command, text: &str) -> Result<()> {
        let id = command.id.clone();
        self.ok(command, None).await?;

        let request = Request::Message {
            id: self.daemon.next_id(),
            content: text.to_string(),
            images: command.images(),
            system_reminder: None,
            active_skill: None,
            no_reply: false,
            expected_run_id: None,
        };
        self.execute_turn(id, text, request).await
    }

    async fn execute_turn(&mut self, command_id: Option<Value>, prompt_text: &str, request: Request) -> Result<()> {
        let mut next = Some((command_id, prompt_text.to_string(), request));
        while let Some((command_id, prompt_text, request)) = next.take() {
            let request_id = request.id();
            let mut turn = Turn::new(
                self.state.provider.clone(),
                self.state.model.clone(),
                self.message_seq,
                self.a2ui_negotiated,
            );
            self.out.send_all(turn.begin(&prompt_text)).await?;
            self.prompt_in_flight = true;
            let mut cancel_requested = false;

            let (terminal, error) = match self.daemon.send(&request).await {
                Ok(()) => self.drive_turn(&mut turn, request_id, &mut cancel_requested).await?,
                Err(error) => {
                    crate::logging::warn(&format!("rpc: prompt write failed: {error}"));
                    let reason = format!("{}: {error}", link::DISCONNECTED);
                    self.drop_pending_prompt(Some(&reason));
                    (Terminal::Failed, Some(reason))
                }
            };
            self.prompt_in_flight = false;
            self.message_seq = turn.message_seq();
            self.state.message_count += turn.messages().len();
            self.out.send_all(turn.finish()).await?;
            if self.a2ui_negotiated {
                self.recorded_turn_messages.extend(turn.messages().iter().cloned());
            }
            self.out
                .send(&frame::prompt_result(
                    command_id.as_ref(),
                    terminal.status(),
                    true,
                    error.as_deref(),
                ))
                .await?;
            self.out.send(&frame::session_settled()).await?;
            for (id, reason) in std::mem::take(&mut self.dropped_prompts) {
                let status = if reason.is_some() {
                    Terminal::Failed
                } else {
                    Terminal::Aborted
                }
                .status();
                self.out
                    .send(&frame::prompt_result(id.as_ref(), status, false, reason.as_deref()))
                    .await?;
                self.out.send(&frame::session_settled()).await?;
            }

            self.expecting_stale_interrupt_before_ack = cancel_requested;
            if let Some(pending) = self.pending_abort_prompt.take() {
                let request = Request::Message {
                    id: self.daemon.next_id(),
                    content: pending.text.clone(),
                    images: pending.images,
                    system_reminder: None,
                    active_skill: None,
                    no_reply: false,
                    expected_run_id: None,
                };
                next = Some((pending.command_id, pending.text, request));
            }
        }
        Ok(())
    }

    async fn handle_negotiate_protocol(&mut self, command: &Command) -> Result<()> {
        let requested = match command.a2ui_negotiation() {
            Ok(requested) => requested,
            Err(error) => {
                return self.fail(command, &error.to_string(), Some("invalid_request")).await;
            }
        };
        match requested {
            Some(caps) => {
                let request = link::build_configure_a2ui_request(self.daemon.next_id(), Some(&caps))?;
                match self.daemon.request_settled(&request).await {
                    Ok(ServerEvent::Done { .. } | ServerEvent::Ack { .. }) => {}
                    Ok(ServerEvent::Error { message, .. }) => {
                        return self.fail(command, &message, Some("a2ui_configure_failed")).await;
                    }
                    Ok(other) => {
                        return self
                            .fail(
                                command,
                                &format!("unexpected daemon reply to configure_a2ui: {other:?}"),
                                Some("a2ui_configure_failed"),
                            )
                            .await;
                    }
                    Err(error) => {
                        return self
                            .fail(command, &error.to_string(), Some("a2ui_configure_failed"))
                            .await;
                    }
                }
                self.a2ui_negotiated = true;
                self.a2ui_capabilities = Some(caps);
                self.ok(
                    command,
                    Some(json!({
                        "protocolVersion": frame::PROTOCOL_VERSION,
                        "capabilities": [command::A2UI_CAPABILITY_V1],
                    })),
                )
                .await
            }
            None => {
                if self.a2ui_negotiated {
                    let request = link::build_configure_a2ui_request(self.daemon.next_id(), None)?;
                    match self.daemon.request_settled(&request).await {
                        Ok(ServerEvent::Done { .. } | ServerEvent::Ack { .. }) => {}
                        Ok(ServerEvent::Error { message, .. }) => {
                            return self.fail(command, &message, Some("a2ui_configure_failed")).await;
                        }
                        Ok(other) => {
                            return self
                                .fail(
                                    command,
                                    &format!("unexpected daemon reply to configure_a2ui: {other:?}"),
                                    Some("a2ui_configure_failed"),
                                )
                                .await;
                        }
                        Err(error) => {
                            return self
                                .fail(command, &error.to_string(), Some("a2ui_configure_failed"))
                                .await;
                        }
                    }
                    self.a2ui_negotiated = false;
                    self.a2ui_capabilities = None;
                }
                self.ok(command, Some(json!({"protocolVersion": frame::PROTOCOL_VERSION})))
                    .await
            }
        }
    }

    async fn handle_a2ui_event_idle(&mut self, command: &Command) -> Result<()> {
        if !self.a2ui_negotiated {
            return self
                .fail(
                    command,
                    "a2ui_event requires negotiating the a2ui_v1 capability",
                    Some("invalid_request"),
                )
                .await;
        }
        let (envelope, data_model) = match command.a2ui_event_payload() {
            Ok(payload) => payload,
            Err(error) => {
                return self.fail(command, &error.to_string(), Some("invalid_request")).await;
            }
        };
        if a2ui_event_starts_turn(&envelope) {
            let id = command.id.clone();
            self.ok(command, None).await?;
            let summary = a2ui_event_summary(&envelope);
            let request = Request::A2uiEvent {
                id: self.daemon.next_id(),
                envelope,
                data_model,
            };
            return self.execute_turn(id, &summary, request).await;
        }

        let request = Request::A2uiEvent {
            id: self.daemon.next_id(),
            envelope,
            data_model,
        };
        match self.daemon.request_settled(&request).await {
            Ok(ServerEvent::ContextMessageAdded { .. } | ServerEvent::Done { .. }) => self.ok(command, None).await,
            Ok(ServerEvent::Error { message, .. }) => self.fail(command, &message, Some("invalid_request")).await,
            Ok(other) => {
                self.fail(
                    command,
                    &format!("unexpected daemon reply to a2ui_event: {other:?}"),
                    Some("a2ui_event_failed"),
                )
                .await
            }
            Err(error) => self.fail(command, &error.to_string(), Some("a2ui_event_failed")).await,
        }
    }

    /// Forward events until the turn's terminal arrives, handling the commands a
    /// host sends while a turn runs. Returns how the turn ended and, when it
    /// failed, why.
    ///
    /// `cancel_requested` stays set only when the daemon still owes the cancel
    /// its `Interrupted`. The end of stdin does not end the turn: a host that
    /// pipes one prompt in still gets its answer.
    async fn drive_turn(
        &mut self,
        turn: &mut Turn,
        request_id: u64,
        cancel_requested: &mut bool,
    ) -> Result<(Terminal, Option<String>)> {
        let mut stdin_open = true;
        loop {
            // The select borrows two fields for as long as its futures live, so
            // it yields a value and every use of `self` happens afterwards.
            let next = tokio::select! {
                event = self.foreground.recv() => Next::Event(event),
                inbound = self.commands.recv(), if stdin_open => Next::Inbound(inbound),
                () = tokio::time::sleep(USAGE_WAIT), if turn.awaits_usage() => Next::UsageLate,
            };
            match next {
                Next::Event(Some(event)) => {
                    if self.expecting_stale_interrupt_before_ack {
                        if matches!(&event, ServerEvent::Ack { id } if *id == request_id)
                            || matches!(
                                &event,
                                ServerEvent::TextDelta { .. }
                                    | ServerEvent::ReasoningDelta { .. }
                                    | ServerEvent::ToolStart { .. }
                            )
                        {
                            self.expecting_stale_interrupt_before_ack = false;
                        } else if matches!(&event, ServerEvent::Interrupted) {
                            self.expecting_stale_interrupt_before_ack = false;
                            continue;
                        }
                    }
                    if matches!(&event, ServerEvent::Interrupted) {
                        *cancel_requested = false;
                    }
                    let terminal = classify(&event, request_id, turn.interrupted());
                    self.state.observe(&event);
                    self.out.send_all(turn.event(event)).await?;
                    if let Some(end) = terminal {
                        return Ok(end);
                    }
                }
                // The daemon connection ended mid-turn, so no terminal arrives.
                Next::Event(None) => {
                    self.drop_pending_prompt(Some(link::DISCONNECTED));
                    self.out.send(&frame::notice("error", link::DISCONNECTED)).await?;
                    return Ok((Terminal::Failed, Some(link::DISCONNECTED.to_string())));
                }
                Next::UsageLate => self.out.send_all(turn.flush_message()).await?,
                Next::Inbound(Some(Inbound::Line(buffer))) => {
                    let text = String::from_utf8_lossy(&buffer);
                    let Some(command) = command::parse(&text) else {
                        continue;
                    };
                    self.in_turn_command(turn, &command, cancel_requested).await?;
                }
                Next::Inbound(Some(Inbound::Failed(error))) => {
                    self.pending_abort_prompt = None;
                    anyhow::bail!("stdin read failed: {error}");
                }
                Next::Inbound(Some(Inbound::Eof)) | Next::Inbound(None) => stdin_open = false,
            }
        }
    }

    /// Give up the replacement prompt that waits for the running turn to end.
    fn drop_pending_prompt(&mut self, reason: Option<&str>) {
        if let Some(pending) = self.pending_abort_prompt.take() {
            self.dropped_prompts
                .push((pending.command_id, reason.map(str::to_string)));
        }
    }

    /// Write a request that belongs to the running turn. A daemon that went away
    /// ends the turn through its event stream, so a failed write is only logged.
    async fn send_in_turn(&mut self, request: Request) {
        if let Err(error) = self.daemon.send(&request).await {
            crate::logging::warn(&format!("rpc: request {} not delivered: {error}", request.id()));
        }
    }

    /// A command that arrived while the turn was running. The turn itself ends
    /// only on a daemon event, so nothing here returns a terminal.
    async fn in_turn_command(&mut self, turn: &mut Turn, command: &Command, cancel_requested: &mut bool) -> Result<()> {
        match &command.kind {
            Kind::Abort => {
                self.drop_pending_prompt(None);
                *cancel_requested = true;
                self.ok(command, None).await?;
                let id = self.daemon.next_id();
                self.send_in_turn(Request::Cancel { id }).await;
                Ok(())
            }
            Kind::AbortAndPrompt => {
                let Some(text) = command.message() else {
                    self.fail(command, "message required", Some("invalid_request")).await?;
                    return Ok(());
                };
                self.ok(command, None).await?;
                self.drop_pending_prompt(None);
                self.pending_abort_prompt = Some(PendingPrompt {
                    command_id: command.id.clone(),
                    text: text.to_string(),
                    images: command.images(),
                });
                *cancel_requested = true;
                let id = self.daemon.next_id();
                self.send_in_turn(Request::Cancel { id }).await;
                Ok(())
            }
            Kind::Steer | Kind::FollowUp => {
                let Some(text) = command.message() else {
                    self.fail(command, "message required", Some("invalid_request")).await?;
                    return Ok(());
                };
                self.ok(command, None).await?;
                let interrupt = Request::SoftInterrupt {
                    id: self.daemon.next_id(),
                    content: text.to_string(),
                    images: command.images(),
                    // Neither may cost the turn a tool call it already planned:
                    // both join once the round's tools have finished.
                    urgent: false,
                    client_id: None,
                };
                self.send_in_turn(interrupt).await;
                Ok(())
            }
            Kind::GetState => {
                let data = self.state_frame();
                self.ok(command, Some(data)).await?;
                Ok(())
            }
            Kind::NegotiateProtocol => {
                self.handle_negotiate_protocol(command).await?;
                turn.set_a2ui_enabled(self.a2ui_negotiated);
                Ok(())
            }
            Kind::A2uiEvent => {
                if !self.a2ui_negotiated {
                    return self
                        .fail(
                            command,
                            "a2ui_event requires negotiating the a2ui_v1 capability",
                            Some("invalid_request"),
                        )
                        .await;
                }
                let (envelope, data_model) = match command.a2ui_event_payload() {
                    Ok(payload) => payload,
                    Err(error) => {
                        return self.fail(command, &error.to_string(), Some("invalid_request")).await;
                    }
                };
                self.ok(command, None).await?;
                let id = self.daemon.next_id();
                self.send_in_turn(Request::A2uiEvent {
                    id,
                    envelope,
                    data_model,
                })
                .await;
                Ok(())
            }
            _ => {
                // Anything that would change the session waits: a queued
                // `message` would interleave with the running turn.
                let error = format!("{} is not available while a prompt runs", command.kind.name());
                self.fail(command, &error, Some("busy")).await?;
                Ok(())
            }
        }
    }
}

/// Whether this event ends the turn, how, and why when it failed. A cancelled
/// turn usually ends with its own `Done` or `Error` first and the cancel's
/// `Interrupted` after it, so `interrupted` decides what those terminals mean.
fn classify(event: &ServerEvent, request_id: u64, interrupted: bool) -> Option<(Terminal, Option<String>)> {
    match event {
        ServerEvent::Done { id } | ServerEvent::ContextMessageAdded { id } if *id == request_id => {
            let terminal = if interrupted {
                Terminal::Aborted
            } else {
                Terminal::Completed
            };
            Some((terminal, None))
        }
        ServerEvent::Error { id, message, .. } if *id == request_id => Some(if interrupted {
            (Terminal::Aborted, None)
        } else {
            (Terminal::Failed, Some(message.clone()))
        }),
        ServerEvent::Interrupted => Some((Terminal::Aborted, None)),
        _ => None,
    }
}

fn a2ui_event_starts_turn(envelope: &Value) -> bool {
    let Some(obj) = envelope.as_object() else {
        return false;
    };
    let Some(version) = obj.get("version").and_then(Value::as_str) else {
        return false;
    };
    if version != command::A2UI_VERSION_V1_0 && version != "v0.9" {
        return false;
    }
    obj.contains_key("action") || obj.contains_key("callAgentFunction")
}

fn a2ui_event_summary(envelope: &Value) -> String {
    if let Some(action) = envelope.get("action").and_then(Value::as_object) {
        if let Some(msg) = action
            .get("userMessage")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return msg.to_string();
        }
        if let Some(name) = action.get("name").and_then(Value::as_str) {
            return format!("[A2UI action: {name}]");
        }
    }
    if let Some(call) = envelope.get("callAgentFunction").and_then(Value::as_object)
        && let Some(name) = call
            .get("callFunction")
            .and_then(|c| c.get("@call"))
            .and_then(Value::as_str)
    {
        return format!("[A2UI callAgentFunction: {name}]");
    }
    "[A2UI event]".to_string()
}
