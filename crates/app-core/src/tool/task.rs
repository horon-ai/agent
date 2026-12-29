use super::{
    Registry, Tool, ToolContext, ToolEffects, ToolOutput, WeakRegistry, session_policy, session_tool_policy_shared,
    yield_result,
};
use crate::agent_defs::selection::{Layers, Selection, definition_model, select};
use crate::agent_defs::{self, AgentDefinition, AgentDefinitionError, CHILD_TOOLS, MEMORY_CHILD_TOOLS};
use crate::background;
use crate::provider::Provider;
use crate::session::Session;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use tokio::sync::{Semaphore, oneshot};

mod worker;
use worker::Child;

#[derive(Clone, Debug)]
pub(super) struct Parent {
    provider: Weak<dyn Provider>,
    persistent: bool,
    model: Option<String>,
    cache_root: Option<String>,
    soft_interrupts: horon_agent_agent_runtime::SoftInterruptQueue,
}

/// The models that the provider of `session_id` lists.
pub(super) fn offered_models(session_id: &str) -> Vec<String> {
    session_tool_policy_shared(session_id)
        .and_then(|policy| policy.provider.as_ref()?.upgrade())
        .map_or_else(Vec::new, |provider| provider.available_models_for_switching())
}

pub(crate) fn bind_task_parent(
    session: &Session,
    provider: &Arc<dyn Provider>,
    persistent: bool,
    soft_interrupts: &horon_agent_agent_runtime::SoftInterruptQueue,
) {
    let mut policies = session_policy::SESSION_TOOL_POLICIES
        .write()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(policy) = policies.get_mut(&session.id) {
        let policy = Arc::make_mut(policy);
        policy.model_preset.clone_from(&session.model_preset);
        policy.provider = Some(Arc::downgrade(provider));
        policy.task_parent = session.parent_id.is_none().then(|| Parent {
            provider: Arc::downgrade(provider),
            persistent,
            model: session.subagent_model.clone(),
            cache_root: session.cache_root_id.clone(),
            soft_interrupts: soft_interrupts.clone(),
        });
    }
}

/// The model preset the live session `session_id` is using.
pub(crate) fn session_model_preset(session_id: &str) -> Option<String> {
    session_tool_policy_shared(session_id).and_then(|policy| policy.model_preset.clone())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    context: Option<String>,
    tasks: Vec<Assignment>,
    blocking: Option<bool>,
    #[serde(default)]
    #[allow(dead_code)]
    intent: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    accept_large_output: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    agent: Option<String>,
    name: Option<String>,
    task: String,
    tools: Option<Vec<String>>,
}

struct Prepared {
    name: String,
    label: String,
    prompt: String,
    role: AgentDefinition,
    /// The name the caller asked for when it does not exist and `default` runs instead.
    requested: Option<String>,
    selection: Selection,
    allowed: Vec<String>,
}

fn grants(tools: Option<&[String]>, name: &str) -> bool {
    tools.is_none_or(|tools| {
        tools
            .iter()
            .any(|tool| Registry::resolve_tool_name(tool.trim()) == name)
    })
}

impl Assignment {
    fn prepare(
        self,
        index: usize,
        ctx: &ToolContext,
        permitted: &[&str],
        session_model: Option<&str>,
        preset: Option<&str>,
        offered: &[String],
    ) -> Result<Prepared> {
        ensure!(!self.task.trim().is_empty(), "Task {} is empty", index + 1);
        let agent = self.agent.as_deref().map(str::trim).unwrap_or(agent_defs::TASK_ALIAS);
        ensure!(
            !agent.is_empty() && agent.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_')),
            "Invalid agent name"
        );
        // Naming no role (or the historical `task`) and naming one that does not
        // exist both run `default`. A definition that exists but cannot be read
        // still fails, so a broken file never runs under another role's rules.
        let working_dir = ctx.working_dir.as_deref();
        // `default` names the fallback itself, so it reads a project copy only
        // from a trusted workspace, exactly like an omitted role.
        let (role, requested) = if agent == agent_defs::TASK_ALIAS || agent == agent_defs::DEFAULT_AGENT {
            (agent_defs::resolve_fallback(working_dir)?, None)
        } else {
            match agent_defs::resolve(agent, working_dir) {
                Ok(role) => (role, None),
                Err(AgentDefinitionError::Unknown { .. }) => {
                    (agent_defs::resolve_fallback(working_dir)?, Some(agent.to_string()))
                }
                Err(error) => return Err(error.into()),
            }
        };
        if let Some(schema) = role.output_schema.as_ref() {
            yield_result::validate_schema(schema)?;
        }
        let config = crate::config::config();
        let selection = select(&Layers {
            preset: preset
                .and_then(|name| config.model_presets.get(name))
                .map_or([None, None], |preset| preset.subagent_layers(&role.name)),
            setting: config.subagents.get(&role.name),
            definition_model: definition_model(role.model.as_deref(), offered),
            definition_effort: role.effort.as_deref(),
            session_model,
            task_model: config.agents.task_model.as_deref(),
            task_effort: config.agents.task_effort.as_deref(),
        });
        let name = self.name.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let name = name
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{agent}-{}", index + 1));
        ensure!(
            name.chars().count() <= 64
                && !name.contains('`')
                && !name.chars().any(char::is_control)
                && !name.contains(" · "),
            "Invalid task label"
        );
        let role_tools = role.tools.as_deref();
        let without = role.without();
        let allowed: Vec<String> = permitted
            .iter()
            .copied()
            .filter(|name| role_tools.is_some() || !MEMORY_CHILD_TOOLS.contains(name))
            .filter(|name| grants(role_tools, name) && grants(self.tools.as_deref(), name))
            .filter(|name| !without.contains(*name))
            .map(str::to_owned)
            .collect();
        if allowed.is_empty() {
            let named = [role_tools, self.tools.as_deref()].into_iter().flatten().flatten();
            let named: Vec<&str> = named.map(String::as_str).collect();
            ensure!(
                named.is_empty(),
                "Task {} would run without tools: none of these can be used by role `{}`: {}",
                index + 1,
                role.name,
                named.join(", ")
            );
        }
        Ok(Prepared {
            label: format!("task: {name}"),
            name,
            prompt: self.task,
            role,
            requested,
            selection,
            allowed,
        })
    }
}

pub(super) struct TaskTool {
    registry: WeakRegistry,
    slots: Option<Arc<Semaphore>>,
}

impl TaskTool {
    pub(super) fn new(registry: WeakRegistry) -> Self {
        let limit = crate::config::config().agents.task_max_concurrency;
        Self {
            registry,
            slots: (limit != 0).then(|| Arc::new(Semaphore::new(limit.min(Semaphore::MAX_PERMITS)))),
        }
    }
}

#[async_trait]
impl Tool for TaskTool {
    fn name(&self) -> &str {
        "task"
    }

    fn description(&self) -> &str {
        "Default parallel subagents. Results arrive automatically."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type":"object", "required":["tasks"], "properties":{
                "intent": super::intent_schema_property(),
                "context":{"type":"string","description":"Shared instructions."},
                "blocking":{"type":"boolean","description":"Wait for answers. Omit for live IRC."},
                "tasks":{"type":"array", "items": {"type":"object", "required":["task"], "properties":{
                    "name":{"type":"string"}, "task":{"type":"string"},
                    "agent":{"type":"string","description":"Role: default, plan, worker, tiny, reviewer, memory or custom."},
                    "tools":{"type":"array", "items":{"type":"string"}}
                }}}
            }
        })
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::process()
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let input: Input = serde_json::from_value(input)?;
        ensure!(!input.tasks.is_empty(), "Provide at least one task");
        let registry = self.registry.upgrade().context("The parent registry has closed")?;
        let policy = session_tool_policy_shared(&ctx.session_id).context("Task needs a live parent session")?;
        let parent = policy
            .task_parent
            .as_ref()
            .context("Only a root session may launch tasks")?;
        ensure!(
            !policy.consult && !crate::plan_mode::state_for(&ctx.session_id).is_read_only(),
            "Cannot launch tasks in read-only mode"
        );
        let settings = crate::config::config();
        let shared = crate::spawn_context::validate(input.context.as_deref(), settings.tools.secrets_mode)?
            .map(Arc::<str>::from);
        let registered = registry.tool_names().await;
        let permitted: Vec<_> = CHILD_TOOLS
            .iter()
            .copied()
            .chain(
                MEMORY_CHILD_TOOLS
                    .iter()
                    .copied()
                    .filter(|name| registered.iter().any(|tool| tool == name)),
            )
            .filter(|name| {
                (*name != crate::config::IRC_TOOL || settings.tools.irc)
                    && policy
                        .allowed_tools
                        .as_ref()
                        .is_none_or(|allowed| registry.tool_is_allowed(allowed, name))
                    && !registry.tool_is_disabled(&policy.disabled_tools, name)
                    && policy
                        .load_tiers
                        .as_ref()
                        .is_none_or(|tiers| tiers.tier(name) != crate::config::LoadMode::Off)
                    && !super::sdk::custom(&ctx.session_id, name)
            })
            .collect();
        let provider = parent.provider.upgrade().context("The parent provider has closed")?;
        let offered = provider.available_models_for_switching();
        let prepared = input
            .tasks
            .into_iter()
            .enumerate()
            .map(|(index, task)| {
                let preset = policy.model_preset.as_deref();
                task.prepare(index, &ctx, &permitted, parent.model.as_deref(), preset, &offered)
            })
            .collect::<Result<Vec<_>>>()?;
        let approval = super::run_approval::stricter(
            &ctx.session_id,
            super::approval_override::get(&ctx.session_id).unwrap_or(settings.tools.approval_mode),
        );
        let detached = !policy.memory_only
            && !input.blocking.unwrap_or(false)
            && parent.persistent
            && super::session_can_reach(&registry, &ctx.session_id, "wait");
        let launch = Arc::new(worker::Launch {
            parent: ctx.session_id.clone(),
            parent_soft_interrupts: parent.soft_interrupts.clone(),
            provider,
            registry,
            cache_root: parent.cache_root.clone(),
            directory: ctx.working_dir.as_ref().map(|dir| dir.to_string_lossy().into_owned()),
            approval,
            context: shared,
            slots: self.slots.clone(),
            memory_only: policy.memory_only,
            detached,
            watcher: super::acp_session::child_feed::watcher(&ctx.session_id).filter(|_| !policy.memory_only),
        });
        let children: Vec<Child> = prepared
            .into_iter()
            .map(|plan| Child::new(plan, Arc::clone(&launch)))
            .collect();
        let rows = if detached {
            let mut rows = Vec::with_capacity(children.len());
            for child in children {
                let label = child.label().to_owned();
                let handle = child.handle().map(str::to_owned);
                let session_id = child.session_id().to_owned();
                let role = child.role_fields();
                let (start, ready) = oneshot::channel::<String>();
                let job = background::global()
                    .spawn_with_notify_for_tool_call(
                        "task",
                        Some(label.clone()),
                        &ctx.session_id,
                        true,
                        true,
                        &ctx.tool_call_id,
                        None,
                        ctx.working_dir.as_deref(),
                        move |output| async move {
                            let task_id = ready.await.context("Task launch interrupted")?;
                            let (result, _) = child.run(task_id, Some(&output)).await;
                            Ok(match result {
                                Ok(_) => background::TaskResult::completed(Some(0)),
                                Err(error) => background::TaskResult::failed(None, error.to_string()),
                            })
                        },
                    )
                    .await;
                match job {
                    Ok(job) => {
                        if start.send(job.task_id.clone()).is_err() {
                            rows.push(json!({"name":label, "task_id":job.task_id, "status":"cancelled"}));
                            continue;
                        }
                        let mut row = json!({"name":label, "handle":handle, "task_id":job.task_id, "session_id":session_id, "status":"started"});
                        worker::extend_row(&mut row, role);
                        rows.push(row);
                    }
                    Err(error) => rows.push(json!({"name":label,"status":"failed","error":error.to_string()})),
                }
            }
            rows
        } else {
            let runs = children.into_iter().map(|child| async move {
                let label = child.label().to_owned();
                let handle = child.handle().map(str::to_owned);
                let id = child.session_id().to_owned();
                let role = child.role_fields();
                let (result, profile) = child.run(id.clone(), None).await;
                let mut row = match result {
                    Ok(text) => json!({"name":label, "handle":handle, "session_id":id, "status":"completed", "result":text}),
                    Err(error) => json!({"name":label, "handle":handle, "session_id":id, "status":"failed", "error":error.to_string()}),
                };
                worker::extend_row(&mut row, profile.map_or(role, worker::Profile::into_fields));
                row
            });
            futures::future::join_all(runs).await
        };
        let output = json!({"tasks":rows});
        Ok(ToolOutput::new(output.to_string()).with_metadata(output))
    }
}
