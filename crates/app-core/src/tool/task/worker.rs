use super::{Prepared, Provider, Registry, Session, yield_result};
use crate::agent::Agent;
use crate::agent_result_cache;
use crate::bus::{
    BackgroundTaskProgress, BackgroundTaskProgressEvent, BackgroundTaskProgressKind, BackgroundTaskProgressSource, Bus,
    BusEvent,
};
use crate::config::ApprovalMode;
use crate::message::redact_secrets;
use crate::protocol::ServerEvent;
use crate::server::irc::local_peers::{self, LocalPeerGuard};
use crate::tool::run_approval;
use anyhow::{Context, Result, anyhow, bail, ensure};
use horon_agent_agent_runtime::{SoftInterruptQueue, SoftInterruptSource};
use horon_agent_time::Timestamp;
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

pub(super) struct Launch {
    pub(super) parent: String,
    pub(super) parent_soft_interrupts: SoftInterruptQueue,
    pub(super) provider: Arc<dyn Provider>,
    pub(super) registry: Registry,
    pub(super) cache_root: Option<String>,
    pub(super) directory: Option<String>,
    pub(super) approval: ApprovalMode,
    pub(super) context: Option<Arc<str>>,
    pub(super) slots: Option<Arc<Semaphore>>,
    pub(super) memory_only: bool,
    pub(super) detached: bool,
    /// ACP transcript attachment token captured synchronously while the parent
    /// turn is active so detached children still stream live transcript chunks
    /// even if the parent turn finishes before the child task starts.
    pub(super) transcript_token: Option<u64>,
}

pub(super) struct Child {
    launch: Arc<Launch>,
    plan: Prepared,
    /// The role, model and effort the child started with, kept even when it fails.
    profile: std::sync::Mutex<Option<Profile>>,
    session_id: String,
    child_queue: SoftInterruptQueue,
    peer_guard: Option<LocalPeerGuard>,
    job: Option<String>,
    settled: bool,
}

/// The role, model and effort one child ran with.
#[derive(Debug, Clone)]
pub(super) struct Profile {
    agent: String,
    requested: Option<String>,
    model: String,
    effort: Option<String>,
    /// The configured model the provider refused, when the child fell back.
    fallback_from: Option<String>,
    model_note: Option<String>,
}

impl Profile {
    /// The `agent: <role> · <model> · <effort>` progress summary clients show.
    fn summary(&self) -> String {
        let mut summary = format!("agent: {}", self.agent);
        if let Some(requested) = &self.requested {
            summary.push_str(&format!(" (requested {requested})"));
        }
        summary.push_str(&format!(" · {}", self.model));
        if let Some(wanted) = &self.fallback_from {
            summary.push_str(&format!(" (fallback from {wanted})"));
        }
        if let Some(effort) = &self.effort {
            summary.push_str(&format!(" · {effort}"));
        }
        summary
    }

    /// The fields a task result row carries for this child.
    pub(super) fn into_fields(self) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("agent".into(), self.agent.into());
        if let Some(requested) = self.requested {
            fields.insert("requested_agent".into(), requested.into());
        }
        fields.insert("model".into(), self.model.into());
        fields.insert("effort".into(), self.effort.map_or(Value::Null, Value::from));
        if let Some(note) = self.model_note {
            fields.insert("model_note".into(), note.into());
        }
        fields
    }
}

/// Add a child's role fields to its task result row.
pub(super) fn extend_row(row: &mut Value, fields: Map<String, Value>) {
    if let Some(row) = row.as_object_mut() {
        row.extend(fields);
    }
}

struct Running(Agent);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.request_graceful_shutdown();
        self.0.mark_closed();
        run_approval::clear_floor(self.0.session_id());
        Agent::clear_appended_system_text(self.0.session_id());
        yield_result::discard(self.0.session_id());
        crate::timezone::clear_session_timezone(self.0.session_id());
        crate::persona_session::forget_session(self.0.session_id());
    }
}

impl Child {
    pub(super) fn new(plan: Prepared, launch: Arc<Launch>) -> Self {
        let session_id = crate::id::new_memorable_session_id().0;
        let child_queue = SoftInterruptQueue::new();
        let irc_enabled = plan.allowed.iter().any(|name| name == crate::config::IRC_TOOL);
        let peer_guard = irc_enabled.then(|| {
            local_peers::register_child(
                &session_id,
                &launch.parent,
                &plan.name,
                launch.directory.clone(),
                child_queue.clone(),
                Some(launch.parent_soft_interrupts.clone()),
                local_peers::TaskSchedule {
                    slots: launch.slots.clone(),
                    blocks_parent: !launch.detached,
                },
            )
        });
        Self {
            launch,
            plan,
            profile: std::sync::Mutex::new(None),
            session_id,
            child_queue,
            peer_guard,
            job: None,
            settled: false,
        }
    }

    pub(super) fn session_id(&self) -> &str {
        &self.session_id
    }
    pub(super) fn label(&self) -> &str {
        &self.plan.label
    }
    pub(super) fn handle(&self) -> Option<&str> {
        self.peer_guard.as_ref().map(LocalPeerGuard::handle)
    }

    /// The role fields known before the child starts: its role and the model and
    /// effort its settings ask for (`null` keeps the parent's).
    pub(super) fn role_fields(&self) -> Map<String, Value> {
        let selection = &self.plan.selection;
        let mut fields = Map::new();
        fields.insert("agent".into(), self.plan.role.name.clone().into());
        if let Some(requested) = &self.plan.requested {
            fields.insert("requested_agent".into(), requested.clone().into());
        }
        fields.insert(
            "configured_model".into(),
            selection.model.clone().map_or(Value::Null, Value::from),
        );
        fields.insert(
            "configured_effort".into(),
            selection.effort.clone().map_or(Value::Null, Value::from),
        );
        fields
    }

    fn started_profile(&self) -> Option<Profile> {
        self.profile
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn report(&self, message: String) {
        let Some(job) = &self.job else { return };
        Bus::global().publish(BusEvent::BackgroundTaskProgress(BackgroundTaskProgressEvent {
            task_id: job.clone(),
            tool_name: "task".into(),
            display_name: Some(self.plan.label.clone()),
            session_id: self.launch.parent.clone(),
            progress: BackgroundTaskProgress {
                kind: BackgroundTaskProgressKind::Indeterminate,
                percent: None,
                message: Some(message),
                current: None,
                total: None,
                unit: None,
                eta_seconds: None,
                updated_at: Timestamp::now().to_rfc3339(),
                source: BackgroundTaskProgressSource::Reported,
            },
        }));
    }

    pub(super) async fn run(mut self, job: String, output: Option<&Path>) -> (Result<String>, Option<Profile>) {
        self.job = Some(job);
        if !self.launch.memory_only {
            agent_result_cache::publish_running(&self.session_id, &self.launch.parent, "running");
        }
        self.report("queued".into());
        let mut result = self
            .run_queued()
            .await
            .map(|text| redact_secrets(&text))
            .map_err(|error| anyhow!(redact_secrets(&error.to_string())));
        let profile = self.started_profile();
        if let Some(path) = output {
            let text = match &result {
                // A background result is read as text; a fallback the parent
                // did not see in a result row leads it.
                Ok(answer) => match profile.as_ref().and_then(|profile| profile.model_note.as_deref()) {
                    Some(note) if self.plan.role.output_schema.is_none() => format!("Note: {note}\n\n{answer}"),
                    _ => answer.clone(),
                },
                Err(error) => error.to_string(),
            };
            if let Err(error) = tokio::fs::write(path, text).await {
                result = Err(error.into());
            }
        }
        match &result {
            Ok(text) => {
                if !self.launch.memory_only {
                    yield_result::publish_completion(&self.session_id, &self.launch.parent, text);
                }
                if output.is_none() {
                    self.report(format!("result: {}", preview(text)));
                }
            }
            Err(error) => {
                let message = error.to_string();
                if !self.launch.memory_only {
                    agent_result_cache::publish_failed(&self.session_id, &self.launch.parent, "failed", &message);
                }
                if output.is_none() {
                    self.report(format!("failed: {}", preview(&message)));
                }
            }
        }
        self.settled = true;
        (result, profile)
    }

    async fn run_queued(&self) -> Result<String> {
        let _slot = match &self.launch.slots {
            Some(slots) => Some(slots.acquire().await?),
            None => None,
        };
        if let Some(guard) = &self.peer_guard {
            guard.mark_running();
        }
        let limit = crate::config::config().agents.task_max_runtime_secs;
        if limit == 0 {
            self.execute().await
        } else {
            tokio::time::timeout(Duration::from_secs(limit), self.execute())
                .await
                .context("Task runtime limit exceeded")?
        }
    }

    /// Put the child's provider on the model and effort its role asks for.
    ///
    /// A model the provider refuses leaves the child on the parent's model and
    /// says so in the profile. An effort is moved to the nearest level the model
    /// offers; a model with no selectable level keeps the parent's effort.
    fn apply_selection(&self, provider: &Arc<dyn Provider>) -> Result<Profile> {
        let selection = &self.plan.selection;
        let mut model_note = None;
        let mut fallback_from = None;
        if let Some(wanted) = selection.model.as_deref() {
            let applied = crate::agent::prewalk::concrete_model_id(wanted).and_then(|model| provider.set_model(&model));
            if let Err(error) = applied {
                model_note = Some(redact_secrets(&format!(
                    "{wanted} is unavailable ({error}); ran on {}",
                    provider.model()
                )));
                fallback_from = Some(wanted.to_string());
            }
        }
        let available = provider.available_efforts();
        if let Some(level) = crate::agent_defs::selection::pick_effort(selection.effort.as_deref(), &available) {
            provider.set_reasoning_effort(level)?;
        }
        Ok(Profile {
            agent: self.plan.role.name.clone(),
            requested: self.plan.requested.clone(),
            model: provider.model(),
            effort: provider.reasoning_effort(),
            fallback_from,
            model_note,
        })
    }

    async fn execute(&self) -> Result<String> {
        let launch = &self.launch;
        let role = &self.plan.role;
        let provider = launch.provider.fork();
        let profile = self.apply_selection(&provider)?;
        self.report(profile.summary());
        *self.profile.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(profile);
        self.report("running".into());
        let mut session = Session::create_with_id(
            self.session_id.clone(),
            Some(launch.parent.clone()),
            Some(self.plan.label.clone()),
        );
        session.set_memory_only(launch.memory_only);
        session.working_dir.clone_from(&launch.directory);
        session.cache_root_id.clone_from(&launch.cache_root);
        session.model = Some(provider.model());
        session.reasoning_effort = provider.reasoning_effort();
        let names: Vec<_> = self.plan.allowed.iter().map(String::as_str).collect();
        let registry = launch.registry.with_isolated_tool_subset(&names).await;
        let allowed = self.plan.allowed.iter().cloned().collect();
        crate::i18n::inherit_session_language(&launch.parent, &self.session_id);
        crate::timezone::inherit_session_timezone(&launch.parent, &self.session_id);
        crate::persona_session::inherit_session_persona(
            &launch.parent,
            &self.session_id,
            crate::persona::RenderMode::NameOnly,
        );
        let mut child = Running(Agent::new_with_session(provider, registry, session, Some(allowed)));
        child.0.set_soft_interrupt_queue(self.child_queue.clone());
        run_approval::set_floor(&self.session_id, launch.approval);
        child.0.set_advisor_enabled(false);
        let mut instruction = String::from(
            "Complete only the assigned task. Return your findings or changes and any unresolved issues directly to your parent.",
        );
        if let Some(guard) = self.peer_guard.as_ref() {
            instruction.push_str(&format!(
                "\n\nYour task IRC handle is {:?}. Use `irc` directly. List live siblings with `irc(action=\"list\", include_external=false)`. \
                 Send to their listed handle or session id. Use `reply_to` with the incoming message id. \
                 To receive a first message or reply, use `irc(action=\"wait\", from=\"handle\", timeout_secs=30)` only if it has not already arrived as an <irc> envelope.",
                guard.handle()
            ));
            instruction.push_str(if launch.detached {
                " For live parent help send to `parent` and wait with `from=\"parent\"`."
            } else {
                " The parent is blocked until the tasks finish. You may send to `parent` but do not wait for a parent reply."
            });
        }
        if !role.prompt.trim().is_empty() {
            instruction.push_str("\n\n");
            instruction.push_str(&role.prompt);
        }
        if let Some(schema) = &role.output_schema {
            child.0.install_yield(schema, yield_result::Contract::ResultOnly).await;
        }
        if let Some(context) = &launch.context {
            if launch.memory_only {
                instruction.push_str("\n\n# Shared Context\n");
                instruction.push_str(context);
            } else {
                crate::spawn_context::save(&self.session_id, context)?;
            }
        }
        child.0.set_appended_system_text(&instruction)?;
        let mut transcript = launch
            .transcript_token
            .filter(|_| !launch.memory_only && role.output_schema.is_none())
            .map(|token| Transcript {
                token,
                pending: String::new(),
            });
        let (tx, mut rx) = mpsc::unbounded_channel();
        {
            let turn = child
                .0
                .run_once_streaming_mpsc(&self.plan.prompt, vec![], None, tx.clone());
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    biased;
                    Some(event) = rx.recv() => self.observe(event, &mut transcript)?,
                    result = &mut turn => {
                        result?;
                        while let Ok(event) = rx.try_recv() { self.observe(event, &mut transcript)?; }
                        break;
                    }
                }
            }
        }
        // Drain late-arriving `<irc>` soft interrupts before exiting so parent
        // steering or sibling replies sent right before turn completion are not lost.
        let max_followups = crate::config::config().irc.clamped().max_auto_turns;
        let mut followups = 0u32;
        while followups < max_followups {
            let drained = drain_local_irc(&self.child_queue);
            if drained.is_empty() {
                break;
            }
            followups += 1;
            let combined = drained.join("\n");
            let turn = child.0.run_once_streaming_mpsc(
                &combined,
                vec![],
                Some("Process the late IRC message(s) above and update your answer if needed.".to_string()),
                tx.clone(),
            );
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    biased;
                    Some(event) = rx.recv() => self.observe(event, &mut transcript)?,
                    result = &mut turn => {
                        result?;
                        while let Ok(event) = rx.try_recv() { self.observe(event, &mut transcript)?; }
                        break;
                    }
                }
            }
        }
        if role.output_schema.is_some() {
            match yield_result::take_completion(&self.session_id) {
                Some(yield_result::Completion::Yielded { details }) if details["status"] == "error" => {
                    bail!("{}", details["error"])
                }
                Some(yield_result::Completion::Yielded { details }) => return Ok(details.to_string()),
                _ => bail!("Child did not return the required structured output"),
            }
        }
        let text = child.0.last_assistant_text().context("Child returned no message")?;
        ensure!(!text.trim().is_empty(), "Child finished without a final answer");
        Ok(text)
    }

    fn observe(&self, event: ServerEvent, transcript: &mut Option<Transcript>) -> Result<()> {
        if let Some(stream) = transcript
            && !stream.forward(self, &event)
        {
            // Losing the editor ends only the live view, never the job.
            *transcript = None;
        }
        match event {
            ServerEvent::ToolStart { name, .. } => self.report(format!("tool: {}", preview(&name))),
            ServerEvent::ToolDone { name, error, .. } => {
                let status = if error.is_some() { "error" } else { "done" };
                self.report(format!("{status}: {}", preview(&name)));
            }
            ServerEvent::TurnStopped { message, .. } => bail!("{message}"),
            _ => {}
        }
        Ok(())
    }
}

/// Only the opt-in parent editor sees public text. Hold incomplete lines so
/// a provider splitting a credential across deltas cannot defeat redaction.
struct Transcript {
    token: u64,
    pending: String,
}

impl Transcript {
    fn forward(&mut self, child: &Child, event: &ServerEvent) -> bool {
        let end = match event {
            ServerEvent::TextDelta { text } => {
                self.pending.push_str(text);
                let Some(last) = text.rfind('\n') else { return true };
                self.pending.len() - text.len() + last + 1
            }
            ServerEvent::TextDone | ServerEvent::ToolStart { .. } => self.pending.len(),
            _ => return true,
        };
        if end == 0 {
            return true;
        }
        let Some(sender) = crate::tool::acp_session::transcript_sender(&child.launch.parent, self.token) else {
            return false;
        };
        let message = redact_secrets(&self.pending[..end]);
        self.pending.drain(..end);
        sender
            .send(ServerEvent::Notification {
                from_session: "background_task".into(),
                from_name: Some(child.plan.name.clone()),
                notification_type: crate::protocol::NotificationType::Message {
                    scope: Some("task_transcript".into()),
                    tldr: child.job.clone(),
                },
                message,
            })
            .is_ok()
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.job.is_some() && !self.settled {
            if !self.launch.memory_only {
                agent_result_cache::publish_failed(
                    &self.session_id,
                    &self.launch.parent,
                    "cancelled",
                    "Task cancelled",
                );
            }
            self.report("cancelled".into());
        }
    }
}

fn drain_local_irc(queue: &SoftInterruptQueue) -> Vec<String> {
    let mut pending = match queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut irc = Vec::new();
    let mut kept = Vec::with_capacity(pending.len());
    for item in pending.drain(..) {
        if item.source == SoftInterruptSource::System && item.content.trim_start().starts_with("<irc ") {
            irc.push(item.content);
        } else {
            kept.push(item);
        }
    }
    *pending = kept;
    irc
}

fn preview(text: &str) -> String {
    let stripped = crate::message::strip_ansi_escape_sequences(text);
    stripped.chars().filter(|ch| !ch.is_control()).take(240).collect()
}
