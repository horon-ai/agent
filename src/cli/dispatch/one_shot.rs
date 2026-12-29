use anyhow::{Context, Result};

use super::{Args, commands, provider_init, register_on_demand_server_spawner_for_run};
use crate::agent::Agent;
use crate::cli::args::RunModelOverrides;

pub(super) async fn run(args: &Args, watch_process_signals: bool) -> Result<()> {
    let Some(super::Command::Run {
        message,
        json: emit_json,
        ndjson: emit_ndjson,
        no_pty,
        no_session,
        model_overrides: overrides,
        max_time,
        wait_async,
        warn_cost,
        max_cost,
        system_template,
        print_thoughts,
    }) = &args.command
    else {
        anyhow::bail!("Expected a run command");
    };
    let (emit_json, emit_ndjson) = (*emit_json, *emit_ndjson);
    let mut emitted_structured_error = false;
    let outcome = run_inner(
        args,
        message,
        emit_json,
        emit_ndjson,
        *no_pty,
        *no_session,
        overrides,
        *max_time,
        *wait_async,
        *warn_cost,
        *max_cost,
        system_template.as_deref(),
        *print_thoughts,
        watch_process_signals,
        &mut emitted_structured_error,
    )
    .await;
    if let Err(ref error) = outcome
        && (emit_json || emit_ndjson)
        && !emitted_structured_error
        && !error.is::<commands::RunDeadlineExceeded>()
        && !error.is::<commands::RunInterrupted>()
    {
        let payload = serde_json::json!({
            "type": "error",
            "message": format!("{error:#}"),
        });
        if emit_json {
            if let Ok(text) = serde_json::to_string_pretty(&payload) {
                println!("{text}");
            }
        } else if let Ok(text) = serde_json::to_string(&payload) {
            println!("{text}");
        }
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn run_inner(
    args: &Args,
    message: &str,
    emit_json: bool,
    emit_ndjson: bool,
    no_pty: bool,
    no_session: bool,
    overrides: &RunModelOverrides,
    max_time: Option<std::time::Duration>,
    wait_async: bool,
    warn_cost: Option<f64>,
    max_cost: Option<f64>,
    system_template: Option<&std::path::Path>,
    print_thoughts: bool,
    watch_process_signals: bool,
    emitted_structured_error: &mut bool,
) -> Result<()> {
    if message.trim().is_empty() {
        anyhow::bail!("the message is empty; usage: horon run \"<message>\"");
    }
    super::launch_checks::config_file_was_read()?;
    let a2ui_caps = commands::a2ui_run::build_a2ui_capabilities(overrides.a2ui, &overrides.a2ui_catalog)?;
    let limits = commands::RunLimits {
        max_time,
        watch_process_signals,
        wait_async,
        print_thoughts,
        a2ui: a2ui_caps.is_some(),
    };
    if system_template.is_some() && overrides.system_prompt.is_some() {
        anyhow::bail!("--system-prompt and --system-template cannot be combined: both replace the system prompt");
    }
    if let (Some(warn), Some(max)) = (warn_cost, max_cost)
        && warn > max
    {
        anyhow::bail!("--warn-cost ({warn}) must not exceed --max-cost ({max})");
    }
    if no_session && (args.resume.is_some() || args.continue_latest || args.goal.is_some()) {
        anyhow::bail!(
            "--no-session cannot be combined with --resume, --continue or --goal, which need a stored session"
        );
    }
    let output_schema = overrides
        .output_schema
        .as_deref()
        .map(|schema| Agent::parse_output_schema(&prompt_text(schema)?))
        .transpose()
        .context("--output-schema")?;
    crate::server::hosted_tenant::enforce_at_startup()?;
    register_on_demand_server_spawner_for_run(args.provider.clone(), args.model.clone(), args.provider_profile.clone());
    let provider = provider_init::init_provider_for_run(&args.provider, args.model.as_deref()).await?;
    // Memory extraction and other side requests run on this provider.
    crate::provider::set_active_provider(provider.clone());
    // `run` executes in the shell's project. Resolve memory from that directory
    // so a trusted `.horon/memory.toml` pin reaches a new session's surface.
    let working_dir = Some(std::env::current_dir().context("cannot resolve the working directory")?);
    let registry = crate::tool::Registry::new_with_working_dir(provider.clone(), working_dir.as_deref()).await;
    if no_pty {
        registry.disable_bash_pty().await;
    }
    if commands::run_command_mcp_enabled() {
        // Register cached tool schemas before the first request. On a cold
        // cache, wait briefly for the first connection to advertise schemas.
        registry.register_mcp_tools(None, None, None).await;
        commands::wait_for_cold_cache_mcp_tools(&registry).await;
    }
    // Hooks still run when MCP is disabled, so warn about an unstartable gate unconditionally.
    crate::hooks::startable::warn_about_the_gate(&crate::config::config().hooks);
    if warn_cost.is_some() || max_cost.is_some() {
        crate::spend_cap::install(crate::spend_cap::Limits {
            warn_usd: warn_cost,
            max_usd: max_cost,
        });
    }
    let initial_working_dir = if args.resume.is_none() {
        working_dir.as_deref().map(|dir| dir.to_string_lossy())
    } else {
        None
    };
    let mut agent = if no_session {
        Agent::for_memory_only_run_in(provider.clone(), registry, initial_working_dir.as_deref())
    } else {
        Agent::for_one_shot_run_in(provider.clone(), registry, initial_working_dir.as_deref())
    }
    .closing_after_run();
    let mut goal_note = String::new();
    let setup = (|| {
        commands::restore_agent_session_if_requested(&mut agent, args.resume.as_deref())?;
        if args.resume.is_some() {
            select_launch_model(&mut agent, args)?;
        }
        for directory in &args.add_dir {
            agent.add_additional_dir(directory)?;
        }
        if let Some(name) = args.launch.model_preset.as_deref() {
            for unknown in agent.apply_named_model_preset(name)? {
                super::output::stderr_info(format!("model preset '{name}': no subagent named '{unknown}'"));
            }
        }
        apply_model_overrides(&mut agent, overrides)?;
        if let Some(path) = system_template {
            apply_system_template(&mut agent, path)?;
        }
        if let (Some(title), Some(budget)) = (&args.goal, args.goal_budget) {
            let goal = crate::goal::start_session_goal(
                agent.session_id(),
                agent.working_dir().map(std::path::Path::new),
                title.clone(),
                budget,
            )?;
            if !emit_json && !emit_ndjson {
                super::output::stderr_info(crate::goal::render_goal_detail(&goal));
            }
            // The model knows only what the conversation holds.
            goal_note = format!(
                "[goal] {}\nToken budget: {budget}. When it is met, call the `goal` tool with action `update`, id `{}` and status `completed`.\n\n",
                goal.title, goal.id
            );
        }
        if args.plan {
            crate::plan_mode::mark_run_scoped(agent.session_id());
            crate::plan_mode::command(agent.session_id(), &["on".to_owned()])?;
        }
        Ok(())
    })();
    if let Err(error) = setup {
        agent.mark_closed();
        return Err(error);
    }
    // A new one-shot session was built before any directory was known; adopt the
    // shell's project now. A restored session keeps its stored directory, but its
    // memory surface still has to follow that directory rather than the registry's
    // launch-time guess.
    if agent.working_dir().is_none()
        && let Some(dir) = working_dir.as_deref()
    {
        agent.apply_working_dir_change(&dir.to_string_lossy()).await;
    } else {
        agent.sync_memory_context_registration();
        agent.sync_memory_backend_tools().await;
    }
    if let Err(error) = agent.verify_spend_cap_route(max_cost) {
        agent.mark_closed();
        return Err(error);
    }
    if let Some(schema) = &output_schema {
        agent.require_structured_output(schema).await;
    }
    if let Some(caps) = a2ui_caps {
        agent.set_a2ui_capabilities(Some(caps)).await;
    }
    // User-authored `run` message; later helper turns are synthetic.
    agent.arm_effort_keywords(message);
    *emitted_structured_error = emit_json || emit_ndjson;
    let message = format!("{goal_note}{message}");
    let result =
        commands::run_single_message_with_agent(&mut agent, provider, &message, emit_json, emit_ndjson, limits).await;
    crate::background::global()
        .stop_live_tasks("Interrupted: `horon run` ended before the task finished")
        .await;
    if let Some(summary) = crate::spend_cap::summary() {
        super::output::stderr_info(format!(
            "Estimated spend about ${:.4} over {} priced request(s); {} request(s) had no known price and are not counted{}.",
            summary.spent_usd,
            summary.priced_requests,
            summary.unpriced_requests,
            if summary.stopped {
                "; the spend cap stopped further requests"
            } else {
                ""
            }
        ));
    }
    result
}

/// Restoring a session brings back the model it last used; a model or profile
/// named on the command line wins over that.
fn select_launch_model(agent: &mut Agent, args: &Args) -> Result<()> {
    let spec = crate::cli::launch_overrides::session_model_spec(
        &args.provider,
        args.model.as_deref(),
        args.provider_profile.as_deref(),
        || Ok(agent.session_provider_key()),
    )?;
    if let Some(spec) = spec {
        agent
            .set_model(&spec)
            .with_context(|| format!("The session cannot use {spec}"))?;
    }
    Ok(())
}

fn apply_system_template(agent: &mut Agent, path: &std::path::Path) -> Result<()> {
    let template = crate::restricted_paths::read_regular_file(path)
        .map_err(|error| anyhow::anyhow!("cannot read system template {}: {error}", path.display()))?;
    let cwd = std::env::current_dir()
        .map_err(|error| anyhow::anyhow!("cannot resolve the working directory: {error}"))?
        .display()
        .to_string();
    let now = horon_agent_time::Timestamp::now().to_string();
    let date = now.split_once('T').map_or(now.as_str(), |(day, _)| day).to_owned();
    let model = agent.provider_model();
    let text = crate::prompt::template::render(
        &template,
        &[
            ("cwd", cwd.as_str()),
            ("date", date.as_str()),
            ("model", model.as_str()),
        ],
    )?;
    agent.set_system_prompt(&text);
    Ok(())
}

fn apply_model_overrides(agent: &mut Agent, overrides: &RunModelOverrides) -> Result<()> {
    if let Some(tier) = overrides.service_tier.as_deref() {
        agent.provider_handle().set_service_tier(tier)?;
    }
    if let Some(effort) = overrides.thinking.as_deref() {
        if !agent.provider_handle().available_efforts().contains(&effort) {
            anyhow::bail!("unsupported --thinking value {effort:?} for the selected model");
        }
        agent.set_reasoning_effort(effort)?;
    }
    if let Some(choice) = overrides.advisor.as_deref() {
        agent.set_advisor_enabled(choice == "on");
    }
    if let Some(selector) = overrides.persona.as_deref() {
        // Applied at the first turn start, before the first request.
        crate::persona_session::set_session_persona(agent.session_id(), Some(selector.to_string()));
    }
    if let Some(value) = overrides.system_prompt.as_deref() {
        agent.set_system_prompt(&prompt_text(value)?);
    }
    if let Some(value) = overrides.append_system_prompt.as_deref() {
        agent.set_appended_system_text(&prompt_text(value)?)?;
    }
    if overrides.approve_plan {
        crate::plan_mode::allow_unattended_approval(agent.session_id());
    }
    if let Some(mode) = overrides
        .approval
        .as_deref()
        .and_then(crate::config::ApprovalMode::parse)
    {
        crate::tool::run_approval::set_floor(agent.session_id(), mode);
    }
    Ok(())
}

/// Text given inline, or read from the file named after `@`.
fn prompt_text(value: &str) -> Result<String> {
    match value.strip_prefix('@') {
        Some(path) => crate::restricted_paths::read_regular_file(std::path::Path::new(path))
            .map_err(|error| anyhow::anyhow!("cannot read {path}: {error}")),
        None => Ok(value.to_owned()),
    }
}
