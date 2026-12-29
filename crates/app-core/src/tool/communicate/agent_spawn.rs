//! Spawn request construction for the `swarm` tool, including named agent
//! definitions and the `spawn_many` fan-out.
//!
//! The definition lookup and the batch fan-out live here rather than in
//! `communicate.rs` so the tool module itself stays under its size budget; the
//! resolution rules are in `horon_agent_base::agent_defs`.

use super::{CommunicateInput, REQUEST_ID};
use crate::agent_defs::selection::definition_model;
use crate::agent_defs::{AgentDefinition, AgentDefinitionError, compose_initial_message, discover, resolve};
use crate::protocol::{Request, ServerEvent};
use crate::tool::{Registry, ToolContext, ToolOutput};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Tools a consult child gets. It answers from the source transcript, so it may
/// read and search but never write, run a shell, or reach the network.
const CONSULT_TOOLS: [&str; 4] = crate::session_scope::CONSULT_TOOLS;

/// One child of a `spawn_many` call.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SpawnBatchTask {
    label: Option<String>,
    #[serde(default)]
    initial_message: Option<String>,
    /// Alias for `initial_message`, matching the single `spawn` action.
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    isolation: Option<String>,
    #[serde(default)]
    output_schema: Option<Value>,
}

impl SpawnBatchTask {
    fn normalized_label(&self) -> Option<&str> {
        self.label.as_deref().map(str::trim).filter(|label| !label.is_empty())
    }

    fn initial_message(&self) -> Option<String> {
        self.initial_message
            .as_ref()
            .filter(|message| !message.trim().is_empty())
            .cloned()
            .or_else(|| self.prompt.as_ref().filter(|prompt| !prompt.trim().is_empty()).cloned())
    }
}

/// The resolved spawn arguments of one child, before request construction.
struct SpawnSpec<'a> {
    label: String,
    initial_message: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    isolation: Option<String>,
    output_schema: Option<Value>,
    /// Shared batch background. It reaches the child's system prompt, or is its
    /// first message when the child has no other.
    context: Option<&'a str>,
    /// Session to fork a read-only consult child from.
    source_session: Option<String>,
}

/// Build one `CommSpawn` request, resolving a named agent definition.
///
/// Explicit spawn parameters win over the definition, so a caller can reuse a
/// role and still change its model for one run. An unknown name fails here,
/// before any session exists, and reports the names that do exist.
pub(super) fn spawn_request(ctx: &ToolContext, params: &CommunicateInput, label: String) -> Result<Request> {
    build_request(
        ctx,
        params,
        SpawnSpec {
            label,
            initial_message: params.spawn_initial_message(),
            agent: params.agent.clone(),
            model: params.model.clone(),
            effort: params.effort.clone(),
            isolation: params.isolation.clone(),
            output_schema: params.output_schema.clone(),
            context: None,
            source_session: params.source_session.clone(),
        },
        None,
    )
}

type DefinitionCache = HashMap<String, std::result::Result<AgentDefinition, AgentDefinitionError>>;

fn build_request(
    ctx: &ToolContext,
    params: &CommunicateInput,
    spec: SpawnSpec<'_>,
    cache: Option<&mut DefinitionCache>,
) -> Result<Request> {
    let definition = match spec.agent.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => {
            let resolved = match cache {
                Some(cache) => match cache.get(name) {
                    Some(entry) => entry.clone(),
                    None => {
                        let fetched = resolve(name, ctx.working_dir.as_deref());
                        cache.insert(name.to_owned(), fetched.clone());
                        fetched
                    }
                },
                None => resolve(name, ctx.working_dir.as_deref()),
            };
            Some(resolved.map_err(|error| anyhow::anyhow!(error.to_string()))?)
        }
        None => None,
    };
    let mut initial_message = match definition.as_ref() {
        Some(definition) => compose_initial_message(&definition.prompt, spec.initial_message),
        None => spec.initial_message,
    };
    // A child with a message of its own, from the task or its role, keeps the
    // context in its system prompt. One without would sit idle there, so the
    // context is the message that starts it.
    let mut shared_context = spec
        .context
        .map(str::trim)
        .filter(|context| !context.is_empty())
        .map(str::to_string);
    if initial_message.is_none() {
        initial_message = shared_context.take();
    }
    let output_schema = spec.output_schema.or_else(|| {
        definition
            .as_ref()
            .and_then(|definition| definition.output_schema.clone())
    });
    // A consult replaces the definition's tools with the read-only set: the
    // child's job is to answer from the source transcript, not to act.
    let allowed_tools = if spec.source_session.is_some() {
        Some(CONSULT_TOOLS.iter().map(|tool| tool.to_string()).collect())
    } else {
        definition.as_ref().and_then(|definition| {
            let tools = definition.tools.as_ref()?;
            let names = tools.iter().map(|tool| Registry::resolve_tool_name(tool));
            Some(names.map(str::to_string).collect())
        })
    };
    let disallowed_tools = definition
        .as_ref()
        .map_or_else(Vec::new, |definition| definition.without().into_iter().collect());
    let (configured_model, configured_effort) = configured_selection(definition.as_ref(), &ctx.session_id)?;
    Ok(Request::CommSpawn {
        id: REQUEST_ID,
        session_id: ctx.session_id.clone(),
        working_dir: params.working_dir.clone(),
        initial_message,
        request_nonce: None,
        spawn_mode: params.spawn_mode.clone(),
        model: spec.model.or(configured_model),
        effort: spec.effort.or(configured_effort),
        label: Some(spec.label),
        isolation: spec.isolation.or_else(|| params.isolation.clone()),
        iso_apply: params.iso_apply.clone(),
        output_schema,
        allowed_tools,
        disallowed_tools,
        source_session: spec.source_session,
        shared_context,
    })
}

/// The model and effort a named definition spawns with: the session preset's
/// entry for it (then its `all` entry), its `[subagents.<name>]` setting, then
/// its own frontmatter. A model of `inherit` passes through (the server keeps
/// the coordinator's model) and a `role:<name>` model resolves through the
/// active profile; an effort of `inherit` leaves the effort unset so the swarm
/// default applies.
fn configured_selection(
    definition: Option<&AgentDefinition>,
    session_id: &str,
) -> Result<(Option<String>, Option<String>)> {
    let Some(definition) = definition else {
        return Ok((None, None));
    };
    let config = crate::config::config();
    let [own, all] = crate::tool::session_model_preset(session_id)
        .and_then(|name| config.model_presets.get(&name))
        .map_or([None, None], |preset| preset.subagent_layers(&definition.name));
    let setting = config.subagents.get(&definition.name);
    let pick = |layers: [Option<&String>; 4]| {
        layers
            .into_iter()
            .flatten()
            .map(|value| value.trim())
            .find(|value| !value.is_empty())
            .map(str::to_string)
    };
    let models = [own, all, setting].map(|layer| layer.and_then(|layer| layer.model.as_ref()));
    let efforts = [own, all, setting].map(|layer| layer.and_then(|layer| layer.effort.as_ref()));
    let offered = crate::tool::task::offered_models(session_id);
    let named = definition_model(definition.model.as_deref(), &offered).map(str::to_string);
    let model = pick([models[0], models[1], models[2], named.as_ref()])
        .map(|model| {
            if model.starts_with("role:") {
                crate::agent::prewalk::concrete_model_id(&model)
            } else {
                Ok(model)
            }
        })
        .transpose()?;
    let effort = pick([efforts[0], efforts[1], efforts[2], definition.effort.as_ref()])
        .filter(|effort| !effort.eq_ignore_ascii_case(crate::config::SUBAGENT_INHERIT));
    Ok((model, effort))
}

/// The `spawn` action body.
pub(super) async fn spawn_single(ctx: &ToolContext, params: &CommunicateInput) -> Result<ToolOutput> {
    let label = params.required_spawn_label()?;
    let request = spawn_request(ctx, params, label)?;
    match super::send_request(request).await {
        Ok(ServerEvent::CommSpawnResponse { new_session_id, .. }) if !new_session_id.is_empty() => {
            Ok(ToolOutput::new(format!("Spawned new agent: {}", new_session_id))
                .with_metadata(json!({"session_id": new_session_id})))
        }
        Ok(response) => {
            super::ensure_success(&response)?;
            Err(anyhow::anyhow!("Spawn succeeded but new session ID was not returned."))
        }
        Err(error) => Err(anyhow::anyhow!("Failed to spawn agent: {}", error)),
    }
}

/// One task, prepared into a request or the error that stopped it.
type PreparedTask = std::result::Result<(String, Request), (String, String)>;

/// What one child produced: its session id or the reason it did not start.
type SpawnOutcome = std::result::Result<String, String>;

/// The `spawn_many` action body. One entry per task, in input order.
pub(super) async fn spawn_many(ctx: &ToolContext, params: &CommunicateInput) -> Result<ToolOutput> {
    let tasks = match params.tasks.as_deref() {
        Some(tasks) => tasks,
        None => &[],
    };
    if tasks.is_empty() {
        anyhow::bail!("'tasks' is required for spawn_many and must not be empty");
    }
    // The server would refuse every child that carries it, and a child without a
    // message of its own would take it unchecked: refuse the batch here.
    crate::spawn_context::validate(params.context.as_deref(), crate::config::config().tools.secrets_mode)?;
    // Reject duplicates before any child exists, matching omp's name uniqueness.
    let mut seen: HashSet<String> = HashSet::with_capacity(tasks.len());
    for task in tasks {
        if let Some(label) = task.normalized_label()
            && !seen.insert(label.to_lowercase())
        {
            anyhow::bail!("spawn_many tasks must have unique labels; '{label}' appears more than once");
        }
    }
    // Prepare every task before sending any request, so a bad task cannot start
    // a child that a later validation would have refused.
    let mut def_cache = DefinitionCache::new();
    let mut prepared: Vec<PreparedTask> = Vec::with_capacity(tasks.len());
    for task in tasks {
        prepared.push(prepare_task_cached(ctx, params, task, Some(&mut def_cache)));
    }
    let outcomes = futures::future::join_all(prepared.into_iter().map(|prepared| async move {
        match prepared {
            Ok((label, request)) => (label, run_spawn(request).await),
            Err((label, error)) => (label, Err(error)),
        }
    }))
    .await;
    Ok(render_outcomes(outcomes))
}

/// Resolve one task into a label and a request, or the label and the reason it
/// could not be prepared.
#[cfg(test)]
pub(super) fn prepare_task(ctx: &ToolContext, params: &CommunicateInput, task: &SpawnBatchTask) -> PreparedTask {
    prepare_task_cached(ctx, params, task, None)
}

fn prepare_task_cached(
    ctx: &ToolContext,
    params: &CommunicateInput,
    task: &SpawnBatchTask,
    cache: Option<&mut DefinitionCache>,
) -> PreparedTask {
    let Some(raw_label) = task.normalized_label() else {
        return Err((
            "(unnamed task)".to_string(),
            "every spawn_many task needs a non-blank label".to_string(),
        ));
    };
    let label = raw_label.to_string();
    let spec = SpawnSpec {
        label: label.clone(),
        initial_message: task.initial_message(),
        agent: task.agent.clone().or_else(|| params.agent.clone()),
        model: task.model.clone().or_else(|| params.model.clone()),
        effort: task.effort.clone().or_else(|| params.effort.clone()),
        isolation: task.isolation.clone().or_else(|| params.isolation.clone()),
        output_schema: task.output_schema.clone().or_else(|| params.output_schema.clone()),
        context: params.context.as_deref(),
        source_session: params.source_session.clone(),
    };
    match build_request(ctx, params, spec, cache) {
        Ok(request) => Ok((label, request)),
        Err(error) => Err((label, error.to_string())),
    }
}

/// Send one prepared request and reduce the response to its child id.
async fn run_spawn(request: Request) -> SpawnOutcome {
    match super::send_request(request).await {
        Ok(ServerEvent::CommSpawnResponse { new_session_id, .. }) if !new_session_id.is_empty() => Ok(new_session_id),
        Ok(response) => Err(match super::ensure_success(&response) {
            Ok(()) => "spawn succeeded but no new session id was returned".to_string(),
            Err(error) => error.to_string(),
        }),
        Err(error) => Err(error.to_string()),
    }
}

fn render_outcomes(outcomes: Vec<(String, SpawnOutcome)>) -> ToolOutput {
    let spawned = outcomes.iter().filter(|(_, outcome)| outcome.is_ok()).count();
    let mut output = format!("Spawned {spawned} of {} agent(s):\n", outcomes.len());
    let mut sessions = Vec::new();
    for (label, outcome) in &outcomes {
        match outcome {
            Ok(session_id) => {
                output.push_str(&format!("- {label}: {session_id}\n"));
                sessions.push(json!({"label": label, "session_id": session_id}));
            }
            Err(error) => output.push_str(&format!("- {label}: failed: {error}\n")),
        }
    }
    let failed = outcomes.len() - spawned;
    if failed > 0 {
        output.push_str(&format!("{failed} task(s) failed; the others started.\n"));
    }
    ToolOutput::new(output).with_metadata(json!({
        "spawned": spawned,
        "failed": failed,
        "sessions": sessions,
    }))
}

/// Declare the `spawn`/`spawn_many` arguments that live beside the macro's
/// single-spawn fields.
pub(super) fn spawn_schema_properties(props: &mut serde_json::Map<String, Value>) {
    props.insert(
        "source_session".to_string(),
        json!({
            "type": "string",
            "description": "For spawn: session id to fork as a read-only consult child."
        }),
    );
    props.insert(
        "tasks".to_string(),
        json!({
            "type": "array",
            "description": "spawn_many children in input order; each {label, initial_message?, agent?, model?}.",
            "items": {
                "type": "object",
                "required": ["label"],
                "additionalProperties": true,
                "properties": {
                    "label": { "type": "string", "minLength": 1 },
                    "initial_message": { "type": "string" },
                    "prompt": { "type": "string" },
                    "agent": { "type": "string" },
                    "model": { "type": "string" },
                    "effort": { "type": "string" },
                    "isolation": { "type": "string", "enum": ["none", "worktree", "clone"] },
                    "output_schema": { "type": "object" }
                }
            }
        }),
    );
    props.insert(
        "context".to_string(),
        json!({
            "type": "string",
            "description": "Shared background for each spawn_many child's system prompt."
        }),
    );
}

/// Render the discovered agent definitions for the `list_agent_defs` action.
///
/// Each entry labels its precedence tier (`project`, `user`, or `bundled`) so
/// callers can tell custom definitions apart from built-in roles.
pub(super) fn format_definitions(definitions: &[AgentDefinition]) -> String {
    if definitions.is_empty() {
        let user = crate::storage::home_file("agents/");
        return format!("No agent definitions found. Add Markdown files under .horon/agents/ or {user}.");
    }
    let mut out = format!("{} agent definition(s):\n", definitions.len());
    for definition in definitions {
        let summary = definition.description.as_deref().unwrap_or("(no description)");
        out.push_str(&format!(
            "- {} ({}): {}",
            definition.name,
            definition.source.as_str(),
            summary
        ));
        if let Some(tools) = definition.tools.as_ref() {
            out.push_str(&format!(" [tools: {}]", tools.join(", ")));
        }
        let without = Vec::from_iter(definition.without());
        if !without.is_empty() {
            out.push_str(&format!(" [without: {}]", without.join(", ")));
        }
        if let Some(model) = definition.model.as_deref() {
            out.push_str(&format!(" [model: {model}]"));
        }
        if let Some(effort) = definition.effort.as_deref() {
            out.push_str(&format!(" [effort: {effort}]"));
        }
        if let Some(note) = definition.unread_note() {
            out.push_str(&format!(" [{note}]"));
        }
        out.push('\n');
    }
    out
}

/// The `list_agent_defs` action body.
pub(super) fn list_definitions(ctx: &ToolContext) -> String {
    format_definitions(&discover(ctx.working_dir.as_deref()))
}
