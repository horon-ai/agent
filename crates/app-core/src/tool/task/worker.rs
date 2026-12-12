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
use crate::tool::run_approval;
use anyhow::{Context, Result, bail, ensure};
use horon_agent_time::Timestamp;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};

pub(super) struct Launch {
    pub(super) parent: String,
    pub(super) provider: Arc<dyn Provider>,
    pub(super) registry: Registry,
    pub(super) model: Option<String>,
    pub(super) cache_root: Option<String>,
    pub(super) directory: Option<String>,
    pub(super) approval: ApprovalMode,
    pub(super) context: Option<Arc<str>>,
    pub(super) slots: Option<Arc<Semaphore>>,
    pub(super) memory_only: bool,
}

pub(super) struct Child {
    launch: Arc<Launch>,
    plan: Prepared,
    session_id: String,
    job: Option<String>,
    settled: bool,
}

struct Running(Agent);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.request_graceful_shutdown();
        self.0.mark_closed();
        run_approval::clear_floor(self.0.session_id());
        Agent::clear_appended_system_text(self.0.session_id());
        yield_result::discard(self.0.session_id());
    }
}

impl Child {
    pub(super) fn new(plan: Prepared, launch: Arc<Launch>) -> Self {
        let session_id = crate::id::new_memorable_session_id().0;
        Self {
            launch,
            plan,
            session_id,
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

    pub(super) async fn run(mut self, job: String, output: Option<&Path>) -> Result<String> {
        self.job = Some(job);
        if !self.launch.memory_only {
            agent_result_cache::publish_running(&self.session_id, &self.launch.parent, "running");
        }
        self.report("queued".into());
        let mut result = self
            .run_queued()
            .await
            .map(|text| redact_secrets(&text))
            .map_err(|error| anyhow::anyhow!(redact_secrets(&error.to_string())));
        if let Some(path) = output {
            let text = match &result {
                Ok(answer) => answer.as_str(),
                Err(error) => &error.to_string(),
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
        result
    }

    async fn run_queued(&self) -> Result<String> {
        let _slot = match &self.launch.slots {
            Some(slots) => Some(slots.acquire().await?),
            None => None,
        };
        self.report("running".into());
        let limit = crate::config::config().agents.task_max_runtime_secs;
        if limit == 0 {
            self.execute().await
        } else {
            tokio::time::timeout(Duration::from_secs(limit), self.execute())
                .await
                .context("Task runtime limit exceeded")?
        }
    }

    async fn execute(&self) -> Result<String> {
        let launch = &self.launch;
        let role = self.plan.role.as_ref();
        let provider = launch.provider.fork();
        if let Some(model) = role.and_then(|role| role.model.as_ref()).or(launch.model.as_ref()) {
            provider.set_model(model)?;
        }
        if let Some(effort) = role.and_then(|role| role.effort.as_deref())
            && provider.available_efforts().contains(&effort)
        {
            provider.set_reasoning_effort(effort)?;
        }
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
        let mut child = Running(Agent::new_with_session(provider, registry, session, Some(allowed)));
        run_approval::set_floor(&self.session_id, launch.approval);
        child.0.set_advisor_enabled(false);
        let mut instruction = String::from(
            "Complete only the assigned task. Return your findings or changes and any unresolved issues directly to your parent.",
        );
        if let Some(role) = role {
            instruction.push_str("\n\n");
            instruction.push_str(&role.prompt);
            if let Some(schema) = &role.output_schema {
                yield_result::prepare(&self.session_id, schema.clone());
                child
                    .0
                    .registry_sharing_compaction()
                    .register(
                        yield_result::YIELD_TOOL.into(),
                        Arc::new(yield_result::YieldTool::new(schema)),
                    )
                    .await;
                child.0.allow_tool(yield_result::YIELD_TOOL);
            }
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
        let (tx, mut rx) = mpsc::unbounded_channel();
        {
            let turn = child.0.run_once_streaming_mpsc(&self.plan.prompt, vec![], None, tx);
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    biased;
                    Some(event) = rx.recv() => self.observe(event)?,
                    result = &mut turn => {
                        result?;
                        while let Ok(event) = rx.try_recv() { self.observe(event)?; }
                        break;
                    }
                }
            }
        }
        if role.is_some_and(|role| role.output_schema.is_some()) {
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

    fn observe(&self, event: ServerEvent) -> Result<()> {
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

fn preview(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).take(240).collect()
}
