use crate::agent::Agent;
use crate::protocol::ServerEvent;
use crate::provider::Provider;
use crate::server::{
    SessionInterruptQueues, SwarmMember, VersionedPlan, broadcast_swarm_status, register_background_tool_signal,
    register_session_interrupt_queue, swarm_id_for_session,
};
use crate::session_scope::RoleTools;
use crate::tool::{Registry, RegistryTemplate};
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, PoisonError};
use std::time::{Instant, SystemTime};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Mutex, RwLock};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;

/// Which memory store a headless session gets.
///
/// A bare `bool` here is one typo away from silently reintroducing #729, where
/// every real swarm worker was forced into throwaway test storage and could
/// never read what the session that spawned it remembered. Naming the two cases
/// makes the wrong one hard to pick by accident and obvious in review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum HeadlessMemoryScope {
    /// Real project/global memory, scoped to the session's working directory.
    /// Correct for swarm-spawned workers, which are real user sessions.
    RealProject,
    /// Throwaway isolated storage. Only for debug-socket admin sessions, where
    /// isolation is the entire point.
    IsolatedTest,
}

/// Optional refinements a spawn carries beyond its prompt: a structured-result
/// schema and the tool allow list resolved from a named agent definition.
///
/// They travel together because every spawn path decides both at the same
/// moment, and one argument keeps the spawn signature from growing with each new
/// refinement.
#[derive(Debug, Clone, Default)]
pub(super) struct SpawnExtras {
    /// JSON Schema the child's `yield` tool validates its result against.
    pub output_schema: Option<serde_json::Value>,
    /// Tool allow list for the child; `None` keeps the configured profile.
    pub allowed_tools: Option<Vec<String>>,
    /// Tools the definition takes away from the child.
    pub disallowed_tools: Vec<String>,
    /// Session whose transcript a consult child forks; it reads only.
    pub source_session: Option<String>,
    /// Background for the child's system prompt; see `spawn_context`.
    pub shared_context: Option<String>,
}

/// Load the session a consult child forks from, refusing one outside the
/// caller's spawn tree.
///
/// The live session wins over the stored copy when the caller is still in the
/// sessions map, because a coordinator that has not saved yet cannot be read
/// back from disk.
async fn resolve_consult_source(
    caller_id: Option<&str>,
    source_id: &str,
    sessions: &SessionAgents,
) -> Result<crate::session::Session> {
    let source = crate::session::Session::load(source_id)
        .with_context(|| format!("source_session '{source_id}' could not be read"))?;
    let Some(caller_id) = caller_id else {
        return Ok(source);
    };
    // Clone the handle and drop the map guard before awaiting the agent lock, so
    // a session writer never waits on this read.
    let live_caller = sessions.read().await.get(caller_id).cloned();
    match live_caller {
        Some(agent) => {
            let agent = agent.lock().await;
            crate::session_scope::ensure_visible_from(agent.session_for_split(), &source)?;
        }
        None => crate::session_scope::ensure_visible(caller_id, &source)?,
    }
    Ok(source)
}

/// The event sender of a session no client listens to.
///
/// It stays open while the server runs, because a closed one reads as a member
/// that is gone. All such sessions share it: a channel sets room for its first
/// 32 events aside, which was a sixth of what an idle session holds.
pub(super) fn unheard_events() -> UnboundedSender<ServerEvent> {
    static SHARED: StdMutex<Option<UnboundedSender<ServerEvent>>> = StdMutex::new(None);
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    // The reader ends with its runtime, and the next runtime starts another.
    if let Some(events) = shared.as_ref().filter(|events| !events.is_closed()) {
        return events.clone();
    }
    let (events, mut unheard) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move { while unheard.recv().await.is_some() {} });
    shared.insert(events).clone()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let Ok(meta) = std::fs::metadata(path) else {
        return None;
    };
    let Ok(modified) = meta.modified() else {
        return None;
    };
    Some(FileStamp {
        len: meta.len(),
        modified,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct HeadlessRegistryKey {
    working_dir: Option<PathBuf>,
    memory_scope: HeadlessMemoryScope,
    mcp_pool_ptr: usize,
    horon_home: Option<OsString>,
    run_mcp: Option<OsString>,
    protocol_mode: Option<OsString>,
    config_ptr: usize,
    swarm_prompt_stamps: [Option<FileStamp>; 2],
    memory_toml_stamp: Option<FileStamp>,
}

impl HeadlessRegistryKey {
    fn current(
        working_dir: Option<&Path>,
        memory_scope: HeadlessMemoryScope,
        mcp_pool: Option<&Arc<crate::mcp::SharedMcpPool>>,
    ) -> Self {
        let project_dir = working_dir.unwrap_or(Path::new("."));
        let project_swarm = file_stamp(&project_dir.join(".horon").join("swarm-prompt.md"));
        let global_swarm = match crate::storage::horon_agent_dir() {
            Ok(dir) => file_stamp(&dir.join("swarm-prompt.md")),
            Err(_) => None,
        };
        let memory_toml_stamp = working_dir.and_then(|dir| file_stamp(&dir.join(".horon").join("memory.toml")));
        Self {
            working_dir: working_dir.map(Path::to_path_buf),
            memory_scope,
            mcp_pool_ptr: mcp_pool.map_or(0, |pool| Arc::as_ptr(pool) as usize),
            horon_home: std::env::var_os("HORON_HOME"),
            run_mcp: std::env::var_os("HORON_AGENT_RUN_MCP"),
            protocol_mode: std::env::var_os("HORON_AGENT_PROTOCOL_MODE"),
            config_ptr: crate::config::config() as *const crate::config::Config as usize,
            swarm_prompt_stamps: [project_swarm, global_swarm],
            memory_toml_stamp,
        }
    }
}

static HEADLESS_REGISTRY_TEMPLATES: LazyLock<StdMutex<HashMap<HeadlessRegistryKey, RegistryTemplate>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

async fn headless_registry_for_session(
    provider: Arc<dyn Provider>,
    working_dir: Option<&Path>,
    mcp_pool: Option<Arc<crate::mcp::SharedMcpPool>>,
    memory_scope: HeadlessMemoryScope,
    needs_private_registry: bool,
) -> Registry {
    let template_key =
        (!needs_private_registry).then(|| HeadlessRegistryKey::current(working_dir, memory_scope, mcp_pool.as_ref()));
    if let Some(key) = template_key.as_ref() {
        let templates = HEADLESS_REGISTRY_TEMPLATES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(registry) = templates
            .get(key)
            .and_then(RegistryTemplate::upgrade_for_independent_session)
        {
            return registry;
        }
    }

    let registry = Registry::new_with_working_dir(provider, working_dir).await;
    if memory_scope == HeadlessMemoryScope::IsolatedTest {
        registry.enable_memory_test_mode().await;
    }
    registry
        .register_mcp_tools_for_dir(
            None,
            mcp_pool,
            Some("headless".to_string()),
            working_dir.map(Path::to_path_buf),
        )
        .await;

    if let Some(key) = template_key {
        let mut templates = HEADLESS_REGISTRY_TEMPLATES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        templates.retain(|_, template| template.is_alive());
        if let Some(existing) = templates
            .get(&key)
            .and_then(RegistryTemplate::upgrade_for_independent_session)
        {
            return existing;
        }
        templates.insert(key, registry.downgrade_template());
    }

    registry
}

#[expect(
    clippy::too_many_arguments,
    reason = "headless session creation wires provider, global session, swarm state, interrupts, and MCP pool together"
)]
pub(super) async fn create_headless_session(
    sessions: &SessionAgents,
    global_session_id: &Arc<RwLock<String>>,
    provider_template: &Arc<dyn Provider>,
    command: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    _swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    soft_interrupt_queues: &SessionInterruptQueues,
    model_override: Option<String>,
    provider_key_override: Option<String>,
    route_api_method_override: Option<String>,
    effort_override: Option<String>,
    // JSON Schema the child's `yield` tool validates its result against. The
    // spawn path has already rejected an uncompilable schema.
    output_schema: Option<serde_json::Value>,
    // What a named agent definition leaves the child. The default keeps the
    // configured profile, which is what a spawn without `agent` wants.
    mut role_tools: RoleTools,
    // Session a consult child forks its transcript from; the fork is refused
    // unless that session is in the caller's spawn tree.
    source_session: Option<String>,
    // Validated background for the child's system prompt, stored before the
    // child is registered so its first request already carries it.
    shared_context: Option<String>,
    mcp_pool: Option<Arc<crate::mcp::SharedMcpPool>>,
    report_back_to_session_id: Option<String>,
    memory_scope: HeadlessMemoryScope,
) -> Result<String> {
    let memory_enabled = crate::config::config().features.memory;
    let swarm_enabled = crate::config::config().features.swarm;

    let working_dir = if let Some(path_str) = command.strip_prefix("create_session:") {
        let path_str = path_str.trim();
        if !path_str.is_empty() {
            Some(std::path::PathBuf::from(path_str))
        } else {
            None
        }
    } else {
        None
    };

    let provider = provider_template.fork();
    // A child with `output_schema` calls `install_yield`, mutating `registry.tools`;
    // keep its registry private so sibling sessions never see its `yield` tool.
    let registry = headless_registry_for_session(
        provider.clone(),
        working_dir.as_deref(),
        mcp_pool,
        memory_scope,
        output_schema.is_some(),
    )
    .await;

    // Resolve the consult source before the child exists, so an id outside the
    // caller's spawn tree refuses the spawn instead of starting a child that
    // could not answer.
    let consult_source = match source_session.as_deref() {
        Some(source_id) => {
            Some(resolve_consult_source(report_back_to_session_id.as_deref(), source_id, sessions).await?)
        }
        None => None,
    };
    // A consult child reads a copied transcript and must never write, run a
    // shell, or reach the network. Narrow its tools here, where every spawn
    // path converges, so a wire client naming a source session directly cannot
    // widen them.
    if consult_source.is_some() {
        let tools = crate::session_scope::CONSULT_TOOLS.iter();
        role_tools.allowed = Some(tools.map(|tool| (*tool).to_string()).collect());
    } else if let Some(tools) = role_tools.allowed.as_mut() {
        let tool_cfg = &crate::config::config().tools;
        let irc_disabled = tool_cfg
            .disabled
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(crate::config::IRC_TOOL));
        if tool_cfg.irc && !irc_disabled {
            tools.insert(crate::config::IRC_TOOL.to_string());
        }
    }
    let working_dir_string = working_dir.as_ref().map(|dir| dir.to_string_lossy().into_owned());
    let mut new_agent = Agent::new_with_parent_and_initial_working_dir(
        Arc::clone(&provider),
        registry,
        working_dir_string.as_deref(),
        report_back_to_session_id.clone(),
        role_tools,
    );
    // A worker follows its coordinator's preset; a session without one keeps the
    // default its constructor applied.
    if let Some(coordinator) = report_back_to_session_id.as_deref() {
        new_agent.inherit_model_preset(crate::tool::session_model_preset(coordinator));
    }
    if let Some(source) = consult_source.as_ref() {
        new_agent.install_forked_transcript(source)?;
        // Persist the classification, not only the list this agent was born
        // with: a later agent built for this session must narrow itself too.
        new_agent.mark_consult();
    }
    if consult_source.as_ref().is_none_or(|source| !source.memory_off) {
        new_agent.set_memory_enabled(memory_enabled);
    }
    // Inline swarm mode renders a live gallery of worker viewports in the
    // coordinator TUI; enable the per-agent output tap so this worker streams a
    // throttled output tail onto the bus.
    if matches!(
        crate::config::config().agents.swarm_spawn_mode,
        crate::config::SwarmSpawnMode::Inline
    ) {
        new_agent.set_inline_output_tap(true);
    }
    if provider_key_override.is_some() {
        new_agent.set_session_provider_key(provider_key_override.clone());
    }
    let client_session_id = new_agent.session_id().to_string();
    if consult_source.is_some() {
        crate::tool::mark_session_consult_policy(&client_session_id);
    }

    if let Some(model) = model_override {
        // Build a model-switch request that preserves the coordinator's auth
        // route (e.g. claude-api vs claude-oauth, or an openai-compatible
        // profile) so the spawned headless agent reconstructs the exact
        // provider/auth the coordinator was using instead of a config default.
        let model_request = crate::provider::MultiProvider::model_switch_request_for_session_route(
            &model,
            provider_key_override.as_deref(),
            route_api_method_override.as_deref(),
        );
        // A worker that silently runs a model other than the requested one burns
        // the wrong quota and produces results the caller attributes to the wrong
        // model, with only a log line to explain it (#512, #514, #519). So check
        // the *outcome*, not whether `set_model` returned Ok: a provider that
        // cannot switch is fine as long as it already serves the requested model,
        // and a switch that "succeeds" onto a different model is not.
        let mut switch_error = new_agent.set_model(&model_request).err();
        // The inherited route can name a credential this process no longer
        // has (the coordinator's session predates a credential-type change).
        // Keep the requested model on the credential that does exist instead
        // of refusing the spawn; the outcome check below still guards the model.
        if let Some(error) = switch_error.as_ref()
            && let Some((fallback, _)) = crate::provider::stale_credential_route_fallback(&model_request)
        {
            crate::logging::warn(&format!(
                "Headless session route '{model_request}' is not usable ({error}); retrying via '{fallback}'"
            ));
            if new_agent.set_model(&fallback).is_ok() {
                switch_error = None;
            }
        }
        // An older session can carry a family key (`openai`) for a model its
        // named profile discovered (a gateway route such as
        // `group/deepseek-v4.1-flash`): rebuilt as `openai:<id>`, the built-in
        // catalog refuses it. The bare id runs on the profile this process
        // serves, and the outcome check below still guards the model.
        if switch_error.is_some() && model_request != model.trim() && new_agent.set_model(&model).is_ok() {
            crate::logging::warn(&format!(
                "Headless session route '{model_request}' was refused; running '{model}' on the active profile"
            ));
            switch_error = None;
        }
        if let Some(error) = switch_error.as_ref() {
            crate::logging::warn(&format!(
                "Failed to set headless session model override '{model}' (request '{model_request}'): {error}"
            ));
        }
        let resolved = new_agent.provider_model();
        if !models_are_equivalent(&resolved, &model) {
            let detail = switch_error
                .map(|error| format!(": {error}"))
                .unwrap_or_else(|| " (the switch reported success)".to_string());
            let inherited = provider_key_override.as_deref().unwrap_or("none");
            anyhow::bail!(
                "Cannot spawn session on model '{model}' (request '{model_request}', inherited provider key \
                 '{inherited}'){detail}. It would run '{resolved}' instead; refusing to silently use a \
                 different model. Pass `model` as '<profile>:{model}' naming the provider profile that \
                 serves it, or check that its provider is authenticated."
            );
        }
    }

    let requested_effort = effort_override
        .as_deref()
        .map(str::trim)
        .filter(|effort| !effort.is_empty());
    if let Some(maximum) = crate::config::config().agents.swarm_max_spawn_effort.as_deref()
        && report_back_to_session_id.is_some()
    {
        let inherited = provider.reasoning_effort();
        let supported = provider.available_efforts();
        if let Some(effort) =
            horon_agent_swarm_core::clamp_spawn_effort(requested_effort.or(inherited.as_deref()), maximum, &supported)
                .map_err(|reason| anyhow::anyhow!("agents.swarm_max_spawn_effort '{maximum}': {reason}"))?
        {
            new_agent.set_reasoning_effort(effort)?;
        }
    } else if let Some(effort) = requested_effort
        && let Err(e) = new_agent.set_reasoning_effort(effort)
    {
        crate::logging::warn(&format!(
            "Failed to set headless session reasoning effort override '{effort}': {e}"
        ));
    }

    new_agent.set_debug(true);

    // After the consult fork, which copies the source's context, and before the
    // child is registered: a context that cannot be stored refuses the spawn.
    if let Some(context) = shared_context.as_deref() {
        crate::spawn_context::save(&client_session_id, context).context("the shared context could not be stored")?;
    }

    // A structured-result child gets a tool of its own. This registry was built
    // for this session alone, so the registration cannot reach the coordinator
    // or a sibling; the allow-list and load tier are widened because both were
    // snapshotted before the spawn's schema existed. Installed only after every
    // fallible step above, so a refused spawn leaves no schema slot behind.
    if let Some(schema) = output_schema {
        new_agent
            .install_yield(&schema, crate::tool::yield_result::Contract::WithReport)
            .await;
    }

    {
        let mut current = global_session_id.write().await;
        if current.is_empty() {
            *current = client_session_id.clone();
        }
    }

    let friendly_name = crate::id::extract_session_name(&client_session_id)
        .map(|s| s.to_string())
        .unwrap_or_else(|| client_session_id[..8.min(client_session_id.len())].to_string());
    if let Some(parent) = report_back_to_session_id.as_deref() {
        new_agent.set_child_feed(crate::tool::acp_session::child_feed::ChildFeed::for_worker(
            &client_session_id,
            parent,
            &friendly_name,
        ));
    }

    let agent = Arc::new(Mutex::new(new_agent));
    {
        let mut sessions_guard = sessions.write().await;
        sessions_guard.insert(client_session_id.clone(), Arc::clone(&agent));
    }
    let (provider_model, provider_name, auth_method, effort) = {
        let agent_guard = agent.lock().await;
        register_session_interrupt_queue(
            soft_interrupt_queues,
            &client_session_id,
            agent_guard.soft_interrupt_queue(),
        )
        .await;
        register_background_tool_signal(&client_session_id, agent_guard.background_tool_signal());
        let route_api_method = agent_guard.session_route_api_method();
        let auth_method = agent_guard
            .active_resolved_credential()
            .map(|credential| credential.auth_method_label().to_string())
            .or_else(|| {
                route_api_method.as_deref().and_then(|route| {
                    let route = route.to_ascii_lowercase();
                    if route.contains("oauth") {
                        Some("OAuth".to_string())
                    } else if route.contains("api") || route.contains("compatible") {
                        Some("API key".to_string())
                    } else {
                        None
                    }
                })
            });
        (
            agent_guard.provider_model(),
            agent_guard.provider_name(),
            auth_method,
            crate::session_effort::session_effort(&client_session_id),
        )
    };

    let swarm_id = if swarm_enabled {
        // A spawned worker belongs to its parent's swarm. A standalone
        // headless session is an independent root and gets its own swarm.
        let parent_swarm_id = if let Some(parent_id) = report_back_to_session_id.as_deref() {
            let members = swarm_members.read().await;
            members.get(parent_id).and_then(|member| member.swarm_id.clone())
        } else {
            None
        };
        parent_swarm_id.or_else(|| swarm_id_for_session(&client_session_id))
    } else {
        None
    };

    {
        let now = Instant::now();
        let mut members = swarm_members.write().await;
        members.insert(
            client_session_id.clone(),
            SwarmMember {
                session_id: client_session_id.clone(),
                event_tx: unheard_events(),
                event_txs: HashMap::new(),
                working_dir: working_dir.clone(),
                swarm_id: swarm_id.clone(),
                swarm_enabled,
                status: "ready".to_string(),
                detail: None,
                task_label: None,
                friendly_name: Some(friendly_name.clone()),
                report_back_to_session_id: report_back_to_session_id.clone(),
                latest_completion_report: None,
                role: "agent".to_string(),
                joined_at: now,
                last_status_change: now,
                is_headless: true,
                output_tail: None,
                todo_progress: None,
                todo_items: Vec::new(),
                runtime: crate::protocol::SwarmMemberRuntime {
                    model: Some(provider_model),
                    provider: Some(provider_name),
                    auth_method,
                    effort,
                    elapsed_secs: Some(0),
                },
            },
        );
    }

    if let Some(ref id) = swarm_id {
        let mut swarms = swarms_by_id.write().await;
        swarms
            .entry(id.clone())
            .or_insert_with(HashSet::new)
            .insert(client_session_id.clone());
    }

    // Headless sessions never auto-claim coordinator; only TUI-connected sessions do.
    let is_new_coordinator = false;
    let _ = swarm_coordinators;
    if is_new_coordinator {
        let mut members = swarm_members.write().await;
        if let Some(m) = members.get_mut(&client_session_id) {
            m.role = "coordinator".to_string();
        }
    }

    if let Some(ref id) = swarm_id {
        broadcast_swarm_status(id, swarm_members, swarms_by_id).await;
    }

    crate::runtime_memory_log::emit_event(
        crate::runtime_memory_log::RuntimeMemoryLogEvent::new("session_created", "headless_session_created")
            .with_session_id(client_session_id.clone())
            .with_detail(
                swarm_id
                    .as_deref()
                    .map(|id| format!("headless swarm={id}"))
                    .unwrap_or_else(|| "headless swarm=<none>".to_string()),
            ),
    );

    super::heap_release::after_turn();

    Ok(serde_json::json!({
        "session_id": client_session_id,
        "working_dir": working_dir,
        "swarm_id": swarm_id,
        "friendly_name": friendly_name,
    })
    .to_string())
}

/// Whether a resolved provider model satisfies a requested model id.
///
/// Routes legitimately canonicalize ids (dated aliases, `[1m]`/`[web]` suffixes,
/// and vendor prefixes like `anthropic/`), so compare on a normalized form and
/// allow either side to be a prefix of the other. This exists only to decide
/// whether to log a mismatch, so it errs toward staying quiet.
fn models_are_equivalent(resolved: &str, requested: &str) -> bool {
    fn normalize(model: &str) -> String {
        let model = model.trim().to_ascii_lowercase();
        let bare = model.rsplit('/').next().unwrap_or(&model);
        let bare = bare.split(':').next_back().unwrap_or(bare);
        bare.split('[').next().unwrap_or(bare).trim().to_string()
    }
    let resolved = normalize(resolved);
    let requested = normalize(requested);
    if resolved.is_empty() || requested.is_empty() {
        return true;
    }
    resolved.starts_with(&requested) || requested.starts_with(&resolved)
}
