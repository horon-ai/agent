//! `session/prompt`: content blocks in, streamed `session/update`s out, and a
//! response whose `stopReason` is the true cause the daemon reported.
//!
//! Stop reasons come from the prompt stream. `Done` ends the turn normally;
//! `TurnStopped` (emitted before the terminal `Done`/`Error`,
//! crates/protocol/src/wire/events.rs `TurnStopped`) and `ProviderGuardrail`
//! name the cause; `Interrupted` or any recorded cancel means `cancelled`.

use super::tern::run::{Ran, SLASH_CALL_KEY, Turn};
use super::*;
use crate::protocol::TurnStopReason;
use crate::server::foreground_state::{OUTPUT_LIMIT_STOPS, REFUSAL_STOPS};

pub(super) enum PromptCommand {
    Reply(Result<String>),
    Turn(Turn),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

impl StopReason {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug)]
pub(super) enum TurnEnd {
    Done,
    Error(String),
    /// Left without a terminal event after a cancel (a post-cancel
    /// `TurnStopped`, daemon EOF, or the cancel bound).
    Abandoned,
}

#[derive(Debug, Default)]
pub(super) struct TurnOutcome {
    stop: Option<StopReason>,
    failure: Option<String>,
}

impl TurnOutcome {
    pub(super) fn observe(&mut self, event: &ServerEvent) {
        match event {
            ServerEvent::Interrupted => self.record(StopReason::Cancelled),
            ServerEvent::TurnStopped {
                reason,
                message,
                provider_stop_reason,
            } => match reason {
                TurnStopReason::Interrupted => self.record(StopReason::Cancelled),
                TurnStopReason::ProviderGuardrail => self.record(StopReason::Refusal),
                TurnStopReason::LimitReached => {
                    let output_limit = provider_stop_reason
                        .as_deref()
                        .is_some_and(|reason| OUTPUT_LIMIT_STOPS.contains(&reason));
                    self.record(if output_limit {
                        StopReason::MaxTokens
                    } else {
                        StopReason::MaxTurnRequests
                    });
                }
                TurnStopReason::Failure | TurnStopReason::Crash | TurnStopReason::Unknown => {
                    self.failure.get_or_insert_with(|| message.clone());
                }
            },
            ServerEvent::ProviderGuardrail {
                stop_reason: Some(stop_reason),
                ..
            } if REFUSAL_STOPS.contains(&stop_reason.as_str()) => self.record(StopReason::Refusal),
            _ => {}
        }
    }

    /// The first named cause wins, except that a cancel overrides any cause.
    fn record(&mut self, reason: StopReason) {
        if self.stop.is_none() || reason == StopReason::Cancelled {
            self.stop = Some(reason);
        }
    }

    pub(super) fn resolve(&self, cancel_recorded: bool, end: TurnEnd) -> std::result::Result<StopReason, String> {
        if cancel_recorded {
            return Ok(StopReason::Cancelled);
        }
        if let Some(stop) = self.stop {
            return Ok(stop);
        }
        match end {
            TurnEnd::Done => match &self.failure {
                Some(message) => Err(message.clone()),
                None => Ok(StopReason::EndTurn),
            },
            TurnEnd::Error(message) => Err(message),
            TurnEnd::Abandoned => Ok(StopReason::Cancelled),
        }
    }
}

/// Token usage rides in `_meta`: the v1 `PromptResponse` defines only
/// `stopReason` and `_meta`.
pub(super) fn prompt_response(stop_reason: &str, usage: &TurnUsage) -> Value {
    let mut response = json!({ "stopReason": stop_reason });
    if let Some(usage) = usage.to_acp() {
        response["_meta"] = json!({ "horon-agent": { "usage": usage } });
    }
    response
}

pub(super) fn prompt_from_params(params: &Value) -> std::result::Result<(String, Vec<(String, String)>), String> {
    parse_prompt(params, false)
}

/// The daemon mime an ACP `audio` block's `mimeType` maps to. The daemon turns
/// `audio/wav` and `audio/mpeg` attachments into `input_audio` parts, the two
/// formats an OpenAI-compatible endpoint accepts.
fn audio_mime(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "audio/wav" => Some("audio/wav"),
        "audio/mpeg" | "audio/mp3" => Some("audio/mpeg"),
        _ => None,
    }
}

/// IS-6: `allow_audio` is the v2 connection's advertised `prompt.audio`; v1
/// never advertises it and keeps refusing the block.
///
/// Blocks keep their order in the returned text, joined by a blank line. Each
/// `image` block leaves an `[Image #k]` marker at its position, where `k`
/// counts the prompt's images from 1, which is the order the model sees them
/// in and the order a replay lists them in. An `audio` block joins the
/// returned list too but is not an image: it leaves no marker and is not
/// counted.
pub(super) fn parse_prompt(
    params: &Value,
    allow_audio: bool,
) -> std::result::Result<(String, Vec<(String, String)>), String> {
    let prompt = params
        .get("prompt")
        .and_then(Value::as_array)
        .ok_or_else(|| "Missing required prompt array".to_string())?;
    let mut text_parts = Vec::new();
    let mut images = Vec::new();
    let mut image_count = 0usize;

    for block in prompt {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Text content block missing text".to_string())?;
                text_parts.push(text.to_string());
            }
            Some("image") => {
                let mime_type = block
                    .get("mimeType")
                    .or_else(|| block.get("mime_type"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Image content block missing mimeType".to_string())?;
                let data = block
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Image content block missing data".to_string())?;
                images.push((mime_type.to_string(), data.to_string()));
                image_count += 1;
                text_parts.push(format!("[Image #{image_count}]"));
            }
            Some("audio") if !allow_audio => return Err("audio not supported".to_string()),
            Some("audio") => {
                let mime_type = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Audio content block missing mimeType".to_string())?;
                let mime = audio_mime(mime_type)
                    .ok_or_else(|| format!("Unsupported audio mimeType {mime_type}: use audio/wav or audio/mpeg"))?;
                let data = block
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Audio content block missing data".to_string())?;
                images.push((mime.to_string(), data.to_string()));
            }
            Some("resource") => {
                let resource = block
                    .get("resource")
                    .filter(|resource| resource.get("uri").is_some_and(Value::is_string))
                    .ok_or_else(|| "Resource content block missing resource.uri".to_string())?;
                text_parts.push(format_resource_block(resource));
            }
            Some("resource_link") => {
                let uri = block
                    .get("uri")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Resource link content block missing uri".to_string())?;
                let name = block.get("name").and_then(Value::as_str).unwrap_or(uri);
                text_parts.push(format!("[Resource link: {name} <{uri}>]"));
            }
            Some(other) => {
                return Err(format!("Unsupported ACP prompt content block type: {other}"));
            }
            None => return Err("Prompt content block missing type".to_string()),
        }
    }

    Ok((text_parts.join("\n\n"), images))
}

pub(super) fn format_resource_block(resource: &Value) -> String {
    let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("resource");
    if let Some(text) = resource.get("text").and_then(Value::as_str) {
        format!("[Embedded resource: {uri}]\n{text}")
    } else if let Some(blob) = resource.get("blob").and_then(Value::as_str) {
        let mime = resource
            .get("mimeType")
            .or_else(|| resource.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream");
        format!(
            "[Embedded binary resource: {uri} ({mime}, {} base64 bytes)]",
            blob.len()
        )
    } else {
        format!("[Embedded resource: {uri}]")
    }
}

/// Opaque prefix of the turn's message ids. The daemon request id restarts
/// with every daemon connection, so the clock keeps ids unique across reloads.
pub(super) fn turn_token(prompt_id: u64) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    format!("t{millis}-{prompt_id}")
}

/// Clears the session's busy flag when the prompt's turn is over.
///
/// [`Self::release`] clears it at the point the turn ends, so the session takes
/// its next prompt before this one's response is written; [`Drop`] clears it on
/// every other exit path, including the `?` returns of a failed stdout write.
pub(super) struct PromptRunGuard<'a> {
    session: &'a DaemonSession,
    armed: bool,
}

impl<'a> PromptRunGuard<'a> {
    pub(super) fn new(session: &'a DaemonSession) -> Self {
        Self { session, armed: true }
    }

    /// Leave the busy flag set for whoever answers the prompt from here on
    /// (the v2 stream task), which clears it before it writes that answer.
    pub(super) fn hand_over(mut self) {
        self.armed = false;
    }

    pub(super) fn release(&mut self) {
        if self.armed {
            self.armed = false;
            self.session.prompt_running.store(false, Ordering::SeqCst);
        }
    }
}

impl Drop for PromptRunGuard<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

impl AcpRuntime {
    /// The `usage_update` one daemon `TokenUsage` reports: the context the
    /// turn uses now, against the session's context limit.
    pub(super) async fn write_usage_update(
        &self,
        session: &DaemonSession,
        input: u64,
        output: u64,
        cache_read_input: Option<u64>,
        cache_creation_input: Option<u64>,
    ) -> Result<()> {
        let (provider_name, model_name, context_limit) = {
            let state = session.ui_state.lock().await;
            (state.provider_name.clone(), state.model.clone(), state.context_limit())
        };
        let provider_ref = provider_name.as_deref().unwrap_or("");
        let model_ref = model_name.as_deref().unwrap_or("");
        let used = crate::compaction::effective_context_tokens_from_usage(
            provider_ref,
            input,
            cache_read_input,
            cache_creation_input,
        );
        let mut update = json!({
            "sessionUpdate": "usage_update",
            "used": used,
            "size": context_limit,
        });
        if self.native_tern_presentation() {
            let configured_profile = self
                .provider_profile
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .or_else(|| match &self.provider_choice {
                    ProviderChoice::Profile(name) if !name.trim().is_empty() => Some(name.trim().to_owned()),
                    _ => None,
                })
                .or_else(|| {
                    [
                        "HORON_AGENT_NAMED_PROVIDER_PROFILE",
                        "HORON_AGENT_PROVIDER_PROFILE_NAME",
                    ]
                    .iter()
                    .find_map(|key| {
                        std::env::var(key)
                            .ok()
                            .map(|value| value.trim().to_owned())
                            .filter(|value| !value.is_empty())
                    })
                })
                .or_else(|| crate::config::config().provider.default_provider.clone());
            let cost = session.tern_state.lock().await.record_tokens(
                provider_ref,
                configured_profile.as_deref(),
                model_ref,
                tern::TokenCounts {
                    input,
                    output,
                    cache_read: cache_read_input,
                    cache_creation: cache_creation_input,
                },
            );
            if let Some(cost) = cost
                && let Some(obj) = update.as_object_mut()
            {
                obj.insert("cost".to_owned(), cost);
            }
        }
        self.write_notification(
            "session/update",
            json!({
                "sessionId": session.session_id,
                "update": update,
            }),
        )
        .await
    }

    pub(super) async fn handle_session_prompt(&self, message: IncomingRequest) -> Result<()> {
        let id = message.id;
        let session_id = match required_session_id(&message.params) {
            Ok(session_id) => session_id,
            Err(err) => {
                self.write_error_value(id, JSONRPC_INVALID_PARAMS, err).await?;
                return Ok(());
            }
        };
        let inbound_a2ui = match a2ui::extract_inbound_a2ui_event(&message.params) {
            Ok(event) => event,
            Err(err) => {
                self.write_error_value(id, JSONRPC_INVALID_PARAMS, err.message).await?;
                return Ok(());
            }
        };
        let (text, images) = if inbound_a2ui.is_some() && message.params.get("prompt").is_none() {
            (String::new(), Vec::new())
        } else {
            match prompt_from_params(&message.params) {
                Ok(prompt) => prompt,
                Err(err) => {
                    self.write_error_value(id, JSONRPC_INVALID_PARAMS, err).await?;
                    return Ok(());
                }
            }
        };
        let session = match self.attached_session(&session_id).await {
            Ok(session) => session,
            Err(error) => return self.write_rpc_error(id, error).await,
        };
        let Some(session) = session else {
            return self.write_rpc_error(id, RpcError::session_not_found(&session_id)).await;
        };

        if session
            .prompt_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.write_error_value(
                id,
                JSONRPC_INVALID_PARAMS,
                format!("Session {session_id} is already processing a prompt"),
            )
            .await?;
            return Ok(());
        }

        let cancel = message.cancel;
        if let Err(err) = self
            .run_prompt(id.clone(), session, text, images, inbound_a2ui, &cancel)
            .await
        {
            if cancel.is_recorded() {
                self.write_result(id, prompt_response("cancelled", &TurnUsage::default()))
                    .await?;
            } else {
                self.write_error_value(id, JSONRPC_INTERNAL_ERROR, format!("Prompt failed: {err:#}"))
                    .await?;
            }
        }
        Ok(())
    }

    /// Resolve a prompt's text against Tern slash commands, standard ACP slash
    /// commands, or plain user prose, cancelling any open elicitation call if
    /// `cancel` fires while a Tern command runs.
    pub(super) async fn resolve_prompt_command(
        &self,
        session: &DaemonSession,
        text: String,
        cancel: &CancelSignal,
    ) -> PromptCommand {
        if let Some(command) = self.tern_command(session, &text).await {
            if cancel.is_recorded() {
                return PromptCommand::Cancelled;
            }
            let ran = tokio::select! {
                biased;
                () = cancel.recorded() => {
                    session.client_calls.cancel_key(&self.peer, SLASH_CALL_KEY).await;
                    return PromptCommand::Cancelled;
                }
                ran = self.run_tern_command(session, command) => ran,
            };
            if cancel.is_recorded() {
                session.client_calls.cancel_key(&self.peer, SLASH_CALL_KEY).await;
                return PromptCommand::Cancelled;
            }
            match ran {
                Ran::Reply(text) => PromptCommand::Reply(Ok(text)),
                Ran::Turn(turn) => PromptCommand::Turn(turn),
            }
        } else if let Some(command) = parse_acp_slash_command(&text) {
            let output = match command {
                Ok(command) => self.run_session_command(session, command).await,
                Err(err) => Err(err),
            };
            PromptCommand::Reply(output)
        } else {
            PromptCommand::Turn(Turn::message(text))
        }
    }

    async fn run_prompt(
        &self,
        rpc_id: Value,
        session: Arc<DaemonSession>,
        text: String,
        images: Vec<(String, String)>,
        inbound_a2ui: Option<a2ui::InboundA2uiEvent>,
        cancel: &CancelSignal,
    ) -> Result<()> {
        let mut guard = PromptRunGuard::new(&session);
        let mut turn = Turn::default();
        let mut reply = None;
        if inbound_a2ui.is_none() {
            match self.resolve_prompt_command(&session, text, cancel).await {
                PromptCommand::Reply(output) => reply = Some(output),
                PromptCommand::Turn(asked) => turn = asked,
                PromptCommand::Cancelled => {
                    guard.release();
                    return self
                        .write_result(rpc_id, prompt_response("cancelled", &TurnUsage::default()))
                        .await;
                }
            }
        }
        if let Some(response) = reply {
            guard.release();
            let response = response?;
            self.write_notification(
                "session/update",
                json!({
                    "sessionId": session.session_id,
                    "update": agent_message_chunk(response),
                }),
            )
            .await?;
            self.write_result(rpc_id, prompt_response("end_turn", &TurnUsage::default()))
                .await?;
            return Ok(());
        }

        if cancel.is_recorded() {
            guard.release();
            return self
                .write_result(rpc_id, prompt_response("cancelled", &TurnUsage::default()))
                .await;
        }

        session.settle_cancelled_turn().await;
        // The cancelled turn is behind us: its withdrawn calls are settled, so
        // a request this turn opens may ask the client again (#263).
        session.permissions.end_cancelled_turn();
        session.client_calls.end_cancelled_turn();
        let prompt_id = session.next_id();
        let message = match inbound_a2ui {
            Some(a2ui_event) => Request::A2uiEvent {
                id: prompt_id,
                envelope: a2ui_event.envelope,
                data_model: a2ui_event.data_model,
            },
            None => Request::Message {
                id: prompt_id,
                content: turn.content,
                images,
                system_reminder: turn.system_reminder,
                active_skill: None,
                no_reply: false,
                expected_run_id: turn.expected_run_id,
            },
        };
        let mut events = match session.foreground_request(Some(prompt_id), &message).await {
            Ok(events) => events,
            Err(err) => {
                guard.release();
                return Err(err);
            }
        };
        if cancel.mark_turn_written() {
            // The cancel was recorded before this message reached the daemon,
            // so its handler left the daemon `Cancel` to this prompt (one per
            // prompt, see `CancelSignal::cancel_turn`).
            let cancel_id = session.next_id();
            let _ = session.send(&Request::Cancel { id: cancel_id }).await;
        }

        let session_cwd = session.cwd.lock().await.clone();
        let mut options = MapperOptions::new(&self.client_capabilities(), session_cwd.clone());
        options.a2ui = self.is_a2ui_negotiated();
        let native_tern = self.native_tern_presentation();
        let mut mapper = EventMapper::new(self.profile, options, turn_token(prompt_id));
        let mut outcome = TurnOutcome::default();
        let mut turn_usage = TurnUsage::default();
        let mut cancel_deadline: Option<tokio::time::Instant> = None;
        let mut interrupted_by_daemon = false;
        // The early answer came on a `TurnStopped` (any reason), not on the
        // daemon going away or the cancel bound.
        let mut abandoned_on_turn_stopped = false;
        let end = loop {
            let deadline = cancel_deadline.unwrap_or_else(|| tokio::time::Instant::now() + PROMPT_CANCEL_BOUND);
            let next = tokio::select! {
                event = events.next_routed() => event,
                () = cancel.recorded(), if cancel_deadline.is_none() => {
                    cancel_deadline = Some(tokio::time::Instant::now() + PROMPT_CANCEL_BOUND);
                    continue;
                }
                () = tokio::time::sleep_until(deadline), if cancel_deadline.is_some() => break TurnEnd::Abandoned,
            };
            let event = match next {
                Ok(Routed::Daemon(event)) => *event,
                Ok(Routed::Local(update)) => {
                    self.write_local_update(&session.session_id, &mut mapper, update)
                        .await?;
                    continue;
                }
                Err(_) if cancel.is_recorded() => break TurnEnd::Abandoned,
                Err(err) => {
                    for mut update in mapper.finish_open_tools(false) {
                        let followups = if native_tern {
                            session.tern_state.lock().await.adapt_session_update(
                                &mut update,
                                session_cwd.as_deref(),
                                true,
                                true,
                                false,
                            )
                        } else {
                            Vec::new()
                        };
                        if self
                            .write_notification(
                                "session/update",
                                json!({
                                    "sessionId": session.session_id,
                                    "update": update,
                                }),
                            )
                            .await
                            .is_ok()
                            && let Err(write_err) = self.write_tern_updates(followups).await
                        {
                            crate::logging::debug(&format!(
                                "ACP: could not flush Tern cleanup after disconnect: {write_err:#}"
                            ));
                        }
                    }
                    guard.release();
                    return Err(err);
                }
            };
            interrupted_by_daemon |= matches!(
                event,
                ServerEvent::TurnStopped {
                    reason: TurnStopReason::Interrupted,
                    ..
                }
            );
            if self.profile.is_extended() {
                self.write_horon_agent_extension_event(&session.session_id, &event)
                    .await?;
            }
            match event {
                ServerEvent::Ack { .. } => {}
                ServerEvent::Done { id } | ServerEvent::ContextMessageAdded { id } if id == prompt_id => {
                    break TurnEnd::Done;
                }
                ServerEvent::Error { id, message, .. } if id == prompt_id => break TurnEnd::Error(message),
                ServerEvent::TurnStopped { .. } if cancel.is_recorded() => {
                    abandoned_on_turn_stopped = true;
                    break TurnEnd::Abandoned;
                }
                ServerEvent::TokenUsage {
                    input,
                    output,
                    cache_read_input,
                    cache_creation_input,
                } => {
                    turn_usage.add(input, output, cache_read_input, cache_creation_input);
                    self.write_usage_update(&session, input, output, cache_read_input, cache_creation_input)
                        .await?;
                }
                ServerEvent::AvailableModelsUpdated {
                    provider_name,
                    provider_model,
                    available_models,
                    ..
                } => {
                    let changed = {
                        let mut state = session.ui_state.lock().await;
                        let changed = (!available_models.is_empty() && state.available_models != available_models)
                            || (provider_model.is_some() && state.model != provider_model)
                            || (provider_name.is_some() && state.provider_name != provider_name);
                        if provider_name.is_some() {
                            state.provider_name = provider_name;
                        }
                        if provider_model.is_some() {
                            state.model = provider_model;
                        }
                        if !available_models.is_empty() {
                            state.available_models = available_models;
                        }
                        changed
                    };
                    if changed && self.is_tern_client() {
                        self.write_config_option_update(&session).await?;
                        self.write_available_commands(&session).await?;
                    }
                }
                ServerEvent::ModelChanged {
                    model,
                    provider_name,
                    error,
                    ..
                } => {
                    // Mid-prompt model changes happen on provider failover;
                    // keep the selector in sync.
                    if error.is_none() {
                        {
                            let mut state = session.ui_state.lock().await;
                            state.model = Some(model);
                            if provider_name.is_some() {
                                state.provider_name = provider_name;
                            }
                        }
                        self.write_config_option_update(&session).await?;
                    }
                }
                other => {
                    if native_tern {
                        let (consumed, live_updates) =
                            session.tern_state.lock().await.on_server_event(&other, true, false);
                        self.write_tern_updates(live_updates).await?;
                        if consumed {
                            continue;
                        }
                    }
                    outcome.observe(&other);
                    for mut update in mapper.map_event(other) {
                        let followups = if native_tern {
                            session.tern_state.lock().await.adapt_session_update(
                                &mut update,
                                session_cwd.as_deref(),
                                true,
                                true,
                                false,
                            )
                        } else {
                            Vec::new()
                        };
                        self.write_notification(
                            "session/update",
                            json!({
                                "sessionId": session.session_id,
                                "update": update,
                            }),
                        )
                        .await?;
                        self.write_tern_updates(followups).await?;
                    }
                }
            }
        };

        let interrupted = cancel.is_recorded() || interrupted_by_daemon || matches!(end, TurnEnd::Abandoned);
        for mut update in mapper.finish_open_tools(interrupted) {
            let followups = if native_tern {
                session.tern_state.lock().await.adapt_session_update(
                    &mut update,
                    session_cwd.as_deref(),
                    true,
                    true,
                    false,
                )
            } else {
                Vec::new()
            };
            self.write_notification(
                "session/update",
                json!({
                    "sessionId": session.session_id,
                    "update": update,
                }),
            )
            .await?;
            self.write_tern_updates(followups).await?;
        }

        // From here on no daemon `Cancel` is sent for this turn.
        let daemon_cancel_sent = cancel.retire_daemon_cancel();
        if matches!(end, TurnEnd::Abandoned) {
            // This prompt answered before its own terminal, so the turn is
            // still streaming. When it answered on a `TurnStopped` (the
            // cancel's own `Interrupted`, a peer connection's interrupt, a
            // worker failure or limit), the turn's worker - or, if the cancel
            // aborted it, the cancel path - still sends one `Done`/`Error` for
            // the turn id; whether `Interrupted` and a second `Done` follow
            // depends on who interrupted and whether the worker had finished
            // (crates/app-core/src/server/client_lifecycle.rs:4050-4061,
            // :4131-4133, :4154-4174). So the drain ends at that first
            // terminal and then drops at most one stray note and any further
            // terminal of the old id. Only an answer on daemon EOF or the
            // cancel bound, where nothing of the turn has been seen, waits for
            // the cancel path's `Interrupted` + `Done` pair.
            if abandoned_on_turn_stopped {
                events.drain_worker_turn(prompt_id);
            } else {
                events.drain_cancelled_turn(prompt_id);
            }
            session.mark_cancelled_turn();
        } else if daemon_cancel_sent || interrupted_by_daemon {
            // The turn reported its own terminal, so the daemon has nothing
            // left to send but - when a cancel found the turn already finished
            // - at most one `Interrupted` and no `Done`. Discard that note and
            // never hold back the next prompt's frames.
            events.discard_stray_cancel_note(prompt_id);
            session.mark_cancelled_turn();
        } else {
            drop(events);
        }
        guard.release();
        match outcome.resolve(cancel.is_recorded(), end) {
            Ok(stop) => {
                let mut response = prompt_response(stop.as_str(), &turn_usage);
                if native_tern {
                    tern::adapt_prompt_response(&mut response);
                }
                self.write_result(rpc_id, response).await
            }
            Err(message) => self.write_error_value(rpc_id, JSONRPC_INTERNAL_ERROR, message).await,
        }
    }
}
