//! Runtime-backed slash command execution. No command becomes an agent prompt.
use crate::agent::Agent;
use anyhow::{Result, bail};
use horon_agent_harness_api::RuntimeCommand;
use serde_json::{Value, json};

pub(super) mod mcp;

/// A fresh TUI reads Skills immediately after attaching, while idle background
/// housekeeping may still hold the session. Let that short hold finish, but do
/// not park the request loop on an active turn or widen waits to other commands.
pub(super) async fn try_lock_for_command<T>(
    agent: &tokio::sync::Mutex<T>,
    command: RuntimeCommand,
    is_turn_active: impl FnOnce() -> bool,
    idle_wait: std::time::Duration,
) -> Option<tokio::sync::MutexGuard<'_, T>> {
    if let Ok(guard) = agent.try_lock() {
        return Some(guard);
    }
    if command != RuntimeCommand::Skills || is_turn_active() {
        return None;
    }
    tokio::select! {
        biased;
        guard = agent.lock() => Some(guard),
        () = tokio::time::sleep(idle_wait) => None,
    }
}

pub(super) fn boolean_action(args: &[String], current: bool, toggle_empty: bool) -> Result<Option<bool>> {
    match args {
        [] if toggle_empty => Ok(Some(!current)),
        [] => Ok(None),
        [arg] => match arg.to_ascii_lowercase().as_str() {
            "status" | "show" => Ok(None),
            "on" | "enable" | "enabled" => Ok(Some(true)),
            "off" | "disable" | "disabled" => Ok(Some(false)),
            "toggle" => Ok(Some(!current)),
            _ => bail!("Expected on, off, toggle, or status"),
        },
        _ => bail!("Expected at most one argument"),
    }
}

fn status_only(args: &[String]) -> Result<()> {
    match args {
        [] => Ok(()),
        [arg] if matches!(arg.as_str(), "status" | "show" | "stats") => Ok(()),
        _ => bail!("This command accepts only status, show, or stats"),
    }
}

pub(super) async fn execute(
    agent: &mut Agent,
    command: RuntimeCommand,
    args: &[String],
    swarm_enabled: bool,
    swarm_data: Value,
) -> Result<(Value, String)> {
    let config = crate::config::Config::load();
    let data = match command {
        RuntimeCommand::Review | RuntimeCommand::Judge | RuntimeCommand::Subagent => {
            let role = match command {
                RuntimeCommand::Review => "review",
                RuntimeCommand::Judge => "judge",
                _ => "swarm",
            };
            let (explicit_model, label, requested) = role_args(args, role)?;
            let prompt = match command {
                RuntimeCommand::Review => format!(
                    "Independently review the current working tree changes. Inspect the diff, correctness, regressions, security and tests. Report concrete findings with file references. Do not edit files. User focus: {requested}"
                ),
                RuntimeCommand::Judge => format!(
                    "Independently judge the current implementation against the user request. Inspect actual changes and verification evidence, identify unmet acceptance criteria and missing tests. Do not edit files. User focus: {requested}"
                ),
                _ if requested.trim().is_empty() => bail!("Usage: /subagent <task>"),
                _ => requested,
            };
            let global = match command {
                RuntimeCommand::Review => config.autoreview.model.clone(),
                RuntimeCommand::Judge => config.autojudge.model.clone(),
                _ => agent.subagent_model().or(config.agents.swarm_model.clone()),
            };
            let model = explicit_model.or_else(|| agent.session_for_split().effective_agent_model(role, global));
            let output = agent
                // The spawn runs for this session, so the overflow guard must
                // read the session's budget, not a fresh clone's default one.
                .registry_sharing_compaction()
                .execute(
                    "swarm",
                    json!({"action": "spawn", "label": label, "prompt": prompt, "model": model}),
                    crate::tool::ToolContext {
                        session_id: agent.session_id().into(),
                        message_id: crate::id::new_id("msg"),
                        tool_call_id: crate::id::new_id("call"),
                        working_dir: agent.working_dir().map(std::path::PathBuf::from),
                        stdin_request_tx: None,
                        graceful_shutdown_signal: None,
                        execution_mode: crate::tool::ToolExecutionMode::Direct,
                    },
                )
                .await?;
            let metadata = output
                .metadata
                .ok_or_else(|| anyhow::anyhow!("Spawn returned no structured session metadata"))?;
            return Ok((
                json!({"spawned_session_id": metadata["session_id"], "role": role, "model": model}),
                output.output,
            ));
        }
        RuntimeCommand::RefreshModelList
        | RuntimeCommand::Continue
        | RuntimeCommand::ResumeAll
        | RuntimeCommand::ServerReload
        | RuntimeCommand::Mcp => {
            bail!("Command must be routed through the server control handler")
        }
        RuntimeCommand::Skills => {
            status_only(args)?;
            agent.registry().skills().write().await.reload_global()?;
            let data = agent.runtime_skills_snapshot();
            return Ok((data.clone(), skills_report(&data)));
        }
        // Package commands own their own module: both read the session's
        // captured package generation and never become a model prompt.
        RuntimeCommand::PackageCommands => return super::package_commands::list(agent).await,
        RuntimeCommand::PackageCommand => return super::package_commands::run(agent, args).await,
        // Role definitions and settings live in their own module, as for packages.
        RuntimeCommand::Subagents => return super::subagents_command::execute(agent, args),
        RuntimeCommand::Context => {
            status_only(args)?;
            agent.runtime_context_snapshot().await
        }
        RuntimeCommand::Info => {
            status_only(args)?;
            json!({"session_id": agent.session_id(), "working_dir": agent.working_dir(),
                "provider": agent.provider_name(), "model": agent.provider_model(),
                "reasoning_effort": agent.provider_reasoning_effort(),
                "context_window": agent.provider_context_window(),
                "approval_mode": config.tools.approval_mode.as_str(),
                "last_usage": agent.last_usage(), "token_usage_totals": agent.token_usage_totals(),
                "memory_enabled": agent.memory_enabled(), "memory_backend": agent.effective_memory_backend().as_str(),
                "swarm_enabled": swarm_enabled,
                "autoreview_enabled": agent.autoreview_enabled().unwrap_or(config.autoreview.enabled),
                "autojudge_enabled": agent.autojudge_enabled().unwrap_or(config.autojudge.enabled),
                "subagent_model": agent.subagent_model(), "transport": agent.provider_handle().transport(),
                "service_tier": agent.provider_handle().service_tier()})
        }
        RuntimeCommand::Memory => {
            return agent.handle_memory_command(args).await;
        }
        RuntimeCommand::Swarm => {
            status_only(args)?;
            json!({"enabled": swarm_enabled, "default_enabled": config.features.swarm, "members": swarm_data})
        }
        RuntimeCommand::Trim => return agent.trim_command(args),
        RuntimeCommand::ModelPreset => match args {
            [] => json!({"presets": config.model_presets.keys().collect::<Vec<_>>()}),
            [action, name] if matches!(action.as_str(), "preview" | "apply") => {
                let preset = config
                    .model_presets
                    .get(name)
                    .ok_or_else(|| anyhow::anyhow!("Unknown model preset: {name}"))?;
                let apply = action == "apply";
                agent.model_preset(preset, apply)?;
                let data = json!({"name": name, "applied": apply, "preset": preset});
                if apply {
                    return Ok((data, format!("Applied model preset '{name}'.")));
                }
                data
            }
            _ => bail!("Usage: /modelpreset [preview|apply <name>]"),
        },
        RuntimeCommand::Agents => {
            let (global, args) = match args.split_first() {
                Some((scope, rest)) if matches!(scope.as_str(), "global" | "default") => (true, rest),
                _ => (false, args),
            };
            match args {
                [] => {}
                [arg]
                    if matches!(
                        arg.as_str(),
                        "show" | "status" | "swarm" | "review" | "judge" | "memory" | "ambient"
                    ) => {}
                [target, model] => {
                    let model = if model == "default" { None } else { Some(model.clone()) };
                    if global {
                        crate::config::Config::set_agent_model_default(target, model.as_deref())?;
                    } else {
                        agent.set_agent_model_override(target, model)?;
                    }
                }
                _ => bail!("Usage: /agents [global] [swarm|review|judge|memory|ambient] [<model>|default]."),
            }
            let config = crate::config::Config::load();
            json!({"scope": if global { "global" } else { "session" }, "defaults": {"swarm": config.agents.swarm_model, "memory": config.agents.memory_model, "review": config.autoreview.model, "judge": config.autojudge.model, "ambient": config.ambient.model}, "overrides": agent.runtime_agent_model_overrides(), "models": agent.available_models_for_switching()})
        }
        RuntimeCommand::SubagentModel => {
            match args {
                [] => {}
                [arg] if matches!(arg.as_str(), "status" | "show") => {}
                [model] => agent.set_subagent_model(if model == "default" { None } else { Some(model.clone()) })?,
                _ => bail!("Usage: /subagent_model [show|default|<model>]"),
            }
            json!({"model": agent.subagent_model(), "configured_default": config.agents.swarm_model, "inherit_model": agent.provider_model()})
        }
        RuntimeCommand::Autoreview => {
            let current = agent.autoreview_enabled().unwrap_or(config.autoreview.enabled);
            if let Some(enabled) = boolean_action(args, current, false)? {
                agent.set_autoreview_enabled(enabled)?;
            }
            json!({"enabled": agent.autoreview_enabled().unwrap_or(config.autoreview.enabled), "default_enabled": config.autoreview.enabled})
        }
        RuntimeCommand::Advisor => {
            let configured = config.advisor.enabled;
            if let Some(enabled) = boolean_action(args, agent.advisor_enabled().unwrap_or(configured), false)? {
                agent.set_advisor_enabled(enabled);
            }
            json!({"enabled": agent.advisor_enabled().unwrap_or(configured), "default_enabled": configured})
        }
        RuntimeCommand::Autojudge => {
            let current = agent.autojudge_enabled().unwrap_or(config.autojudge.enabled);
            if let Some(enabled) = boolean_action(args, current, false)? {
                agent.set_autojudge_enabled(enabled)?;
            }
            json!({"enabled": agent.autojudge_enabled().unwrap_or(config.autojudge.enabled), "default_enabled": config.autojudge.enabled})
        }
        RuntimeCommand::Plan => {
            let (data, message) = crate::plan_mode::command(agent.session_id(), args)?;
            return Ok((data, message));
        }
        // Answered from the notes registry rather than the agent, so the server
        // routes this one before taking the agent lock.
        RuntimeCommand::Observations => return crate::server::session_notes::command(agent.session_id(), args),
        RuntimeCommand::Resources => {
            return super::session_resources::command_resources(agent.session_id(), args).await;
        }
        RuntimeCommand::Irc => {
            return crate::server::irc::command::execute(agent.session_id(), args).await;
        }
        RuntimeCommand::Language => {
            return crate::i18n::command_language(agent.session_id(), args);
        }
        RuntimeCommand::Timezone => {
            return crate::timezone::execute_command(agent.session_id(), args);
        }
        RuntimeCommand::Persona => {
            return crate::persona_session::command(agent.session_id(), args);
        }
        RuntimeCommand::Goal => {
            let [budget, title @ ..] = args else {
                bail!("Usage: /goal <token-budget> <objective>");
            };
            let budget = budget.parse::<u64>()?;
            let goal = crate::goal::start_session_goal(
                agent.session_id(),
                agent.working_dir().map(std::path::Path::new),
                title.join(" "),
                budget,
            )?;
            return Ok((serde_json::to_value(&goal)?, crate::goal::render_goal_detail(&goal)));
        }
        RuntimeCommand::Dirs => {
            let (action, targets) = match args {
                [] => ("list", &[][..]),
                [arg] if matches!(arg.as_str(), "list" | "status" | "show") => ("list", &[][..]),
                [verb, targets @ ..] if matches!(verb.as_str(), "add" | "remove" | "rm") && !targets.is_empty() => {
                    (verb.as_str(), targets)
                }
                _ => bail!("Usage: /dirs [list | add <path> | remove <path>]"),
            };
            for target in targets {
                match action {
                    "add" => {
                        agent.add_additional_dir(target)?;
                    }
                    _ => {
                        agent.remove_additional_dir(target)?;
                    }
                }
            }
            let data = json!({"working_dir": agent.working_dir(), "additional_dirs": agent.additional_dirs()});
            return Ok((data, dirs_report(agent.working_dir(), &agent.additional_dirs())));
        }
        RuntimeCommand::Transport => {
            let provider = agent.provider_handle();
            match args {
                [] => {}
                [arg] if matches!(arg.as_str(), "status" | "show") => {}
                [transport] if matches!(transport.as_str(), "auto" | "https" | "websocket") => {
                    provider.set_transport(transport)?
                }
                _ => bail!("Usage: /transport [status|auto|https|websocket]"),
            }
            json!({"transport": provider.transport(), "provider": provider.display_name()})
        }
        RuntimeCommand::Fast => {
            let provider = agent.provider_handle();
            let current = provider.service_tier();
            let action = match args {
                [] => Some(if current.as_deref() == Some("priority") {
                    "off"
                } else {
                    "priority"
                }),
                [arg] if matches!(arg.as_str(), "status" | "show") => None,
                [arg] if matches!(arg.as_str(), "on" | "fast" | "priority") => Some("priority"),
                [arg] if matches!(arg.as_str(), "off" | "flex" | "auto") => Some(arg.as_str()),
                _ => bail!("Usage: /fast [on|off|priority|flex|auto|status]"),
            };
            if let Some(tier) = action {
                provider.set_service_tier(tier)?;
            }
            json!({"service_tier": provider.service_tier(), "provider": provider.display_name()})
        }
        RuntimeCommand::Overnight
        | RuntimeCommand::Productivity
        | RuntimeCommand::Initiatives
        | RuntimeCommand::Remote
        | RuntimeCommand::Auth
        | RuntimeCommand::Logout => {
            return super::runtime_special_commands::execute(agent, command, args).await;
        }
    };
    let message = serde_json::to_string_pretty(&data)?;
    Ok((data, message))
}

fn role_args(args: &[String], default_label: &str) -> Result<(Option<String>, String, String)> {
    let mut model = None;
    let mut label = default_label.to_string();
    let mut index = 0;
    if let Some(first) = args.first()
        && let Some((provider, _)) = first.split_once(':')
        && matches!(
            provider,
            "openai"
                | "openai-api"
                | "claude"
                | "anthropic"
                | "openrouter"
                | "gemini"
                | "copilot"
                | "cursor"
                | "bedrock"
                | "azure"
                | "grok"
        )
    {
        model = Some(first.clone());
        index = 1;
    }
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "--model" | "--type" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| anyhow::anyhow!("Missing value for {arg}"))?;
                if arg == "--model" {
                    model = Some(value.clone());
                } else {
                    label = value.clone();
                }
                index += 2;
            }
            "--continue" => bail!(
                "Resuming an existing subagent is unavailable here. Use the swarm resume command for that session."
            ),
            flag if flag.starts_with("--") => bail!("Unknown role launch option {flag}"),
            _ => break,
        }
    }
    Ok((model, label, args[index..].join(" ")))
}

/// The `/dirs` listing: the session's working directory, then its extra roots.
fn dirs_report(working_dir: Option<&str>, directories: &[String]) -> String {
    let mut report = String::from("## Workspace directories\n\n");
    if let Some(working_dir) = working_dir {
        report.push_str(&format!("- `{working_dir}` (working directory)\n"));
    }
    for directory in directories {
        report.push_str(&format!("- `{directory}`\n"));
    }
    if directories.is_empty() {
        report.push_str("No additional directories.\n");
    }
    report.push_str(
        "\nAdd one with `/dirs add <path>` or remove one with `/dirs remove <path>`; a root is workspace context, not an approval grant.\n",
    );
    report
}

fn skills_report(data: &Value) -> String {
    let mut report = String::from("## Loaded skills\n\n");
    let loaded = data["skills"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if loaded.is_empty() {
        report.push_str(
            "No skills loaded. Add skills under `~/.horon/skills/<name>/SKILL.md` or the workspace `.horon/skills`.\n",
        );
    }
    for skill in loaded {
        let name = skill["name"].as_str().unwrap_or("");
        let active = if data["active_skill"].as_str() == Some(name) {
            " (active)"
        } else {
            ""
        };
        report.push_str(&format!(
            "- **/{name}{active}**: {}\n  Path: `{}`\n",
            skill["description"].as_str().unwrap_or(""),
            skill["path"].as_str().unwrap_or("")
        ));
    }
    report.push_str("\n## Endorsed skills (recommended by HoronAgent)\n\n");
    for skill in data["endorsed"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        report.push_str(&format!(
            "- **/{}** [{}]: {}\n  Category: {}. Source: {}\n",
            skill["name"].as_str().unwrap_or(""),
            if skill["installed"] == true {
                "installed"
            } else {
                "not installed"
            },
            skill["description"].as_str().unwrap_or(""),
            skill["category"].as_str().unwrap_or(""),
            skill["source"].as_str().unwrap_or("")
        ));
        if skill["installed"] != true
            && let Some(install) = skill["install"].as_str()
        {
            report.push_str(&format!("  Install: `{install}`\n"));
        }
    }
    report.push_str("\nActivate a loaded skill using its slash command. Manage skills with the `manage_skill` tool.\n");
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn skill_catalog_lock_idle_waits_for_the_existing_guard_and_then_reads() {
        use std::future::{Future, poll_fn};
        use std::task::Poll;

        let agent = tokio::sync::Mutex::new(17);
        let background = agent.lock().await;
        let mut request = std::pin::pin!(try_lock_for_command(
            &agent,
            RuntimeCommand::Skills,
            || false,
            std::time::Duration::from_millis(500),
        ));
        // Poll once while the background guard is definitely held. No sleep or
        // runner timing is needed to distinguish a wait from an immediate refusal.
        assert!(poll_fn(|cx| Poll::Ready(request.as_mut().poll(cx).is_pending())).await);
        drop(background);
        assert_eq!(*request.await.expect("idle catalog should acquire the agent"), 17);
    }

    #[tokio::test]
    async fn skill_catalog_lock_active_and_other_commands_do_not_wait_for_a_held_guard() {
        use std::future::{Future, poll_fn};
        use std::task::Poll;

        let agent = tokio::sync::Mutex::new(17);
        let _held = agent.lock().await;
        for (command, active) in [(RuntimeCommand::Skills, true), (RuntimeCommand::Context, false)] {
            let mut request = std::pin::pin!(try_lock_for_command(
                &agent,
                command,
                || active,
                std::time::Duration::from_millis(500),
            ));
            assert!(poll_fn(|cx| Poll::Ready(matches!(request.as_mut().poll(cx), Poll::Ready(None)))).await);
        }
    }

    #[tokio::test]
    async fn skill_catalog_lock_idle_refuses_after_its_wait_budget() {
        let agent = tokio::sync::Mutex::new(17);
        let held = agent.lock().await;
        let result = try_lock_for_command(&agent, RuntimeCommand::Skills, || false, std::time::Duration::ZERO).await;
        assert!(result.is_none(), "a still-held guard must cause a bounded refusal");
        drop(held);
        assert_eq!(*agent.try_lock().expect("timed-out waiter must not hold the guard"), 17);
    }

    #[derive(Default)]
    struct NoInferenceProvider {
        tier: std::sync::Mutex<Option<String>>,
    }
    #[async_trait::async_trait]
    impl crate::provider::Provider for NoInferenceProvider {
        async fn complete(
            &self,
            _: &[crate::message::Message],
            _: &[crate::message::ToolDefinition],
            _: &str,
            _: Option<&str>,
        ) -> Result<crate::provider::EventStream> {
            panic!("Runtime status commands must never invoke a provider");
        }
        fn name(&self) -> &str {
            "test"
        }
        fn fork(&self) -> Arc<dyn crate::provider::Provider> {
            Arc::new(Self::default())
        }
        fn service_tier(&self) -> Option<String> {
            self.tier.lock().unwrap().clone()
        }
        fn set_service_tier(&self, tier: &str) -> Result<()> {
            *self.tier.lock().unwrap() = if tier == "off" { None } else { Some(tier.into()) };
            Ok(())
        }
    }

    /// Restore `HORON_HOME` when the test ends; the store reads it once per
    /// agent, so a test that saves a session must point it at a temp home.
    struct RestoreHome(Option<std::ffi::OsString>);
    impl Drop for RestoreHome {
        fn drop(&mut self) {
            if let Some(value) = &self.0 {
                crate::env::set_var("HORON_HOME", value);
            } else {
                crate::env::remove_var("HORON_HOME");
            }
        }
    }

    fn isolated_home(home: &tempfile::TempDir) -> RestoreHome {
        let old = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        RestoreHome(old)
    }

    async fn test_agent(home: &tempfile::TempDir) -> Agent {
        let provider: Arc<dyn crate::provider::Provider> = Arc::new(NoInferenceProvider::default());
        let registry = crate::tool::Registry::new(provider.clone()).await;
        Agent::new_with_initial_working_dir(provider, registry, home.path().to_str())
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn runtime_commands_read_actual_state_without_inference() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::TempDir::new().unwrap();
        let _restore = isolated_home(&home);
        let mut agent = test_agent(&home).await;
        let goal_args = ["1200".into(), "Ship a fix".into()];
        let (data, message) = execute(&mut agent, RuntimeCommand::Goal, &goal_args, false, Value::Null)
            .await
            .unwrap();
        assert_eq!(data["title"], "Ship a fix");
        assert_eq!(data["budget_tokens"], 1200);
        assert!(message.contains("Ship a fix"));
        let attached = crate::goal::load_attached_goal(agent.session_id(), Some(home.path()))
            .unwrap()
            .unwrap();
        assert_eq!(attached.title, "Ship a fix");
        assert!(
            execute(&mut agent, RuntimeCommand::Goal, &goal_args, false, Value::Null)
                .await
                .is_err()
        );
        for (action, expected) in [("status", false), ("on", true), ("status", true), ("off", false)] {
            let (data, _) = execute(
                &mut agent,
                RuntimeCommand::Advisor,
                &[action.into()],
                false,
                Value::Null,
            )
            .await
            .unwrap();
            assert_eq!(data["enabled"], expected, "advisor {action}");
            assert_eq!(data["default_enabled"], false);
        }
        assert_eq!(agent.advisor_enabled(), Some(false));
        for command in [
            RuntimeCommand::Skills,
            RuntimeCommand::Context,
            RuntimeCommand::Info,
            RuntimeCommand::Memory,
            RuntimeCommand::Agents,
            RuntimeCommand::SubagentModel,
            RuntimeCommand::Autoreview,
            RuntimeCommand::Autojudge,
            RuntimeCommand::Transport,
            RuntimeCommand::Fast,
        ] {
            let (data, message) = execute(&mut agent, command, &["status".into()], true, Value::Null)
                .await
                .unwrap();
            assert!(data.is_object(), "{command:?}");
            assert!(!message.is_empty(), "{command:?}");
            if command == RuntimeCommand::Skills {
                assert!(data["endorsed"].as_array().is_some_and(|skills| !skills.is_empty()));
                assert!(message.contains("Endorsed skills"));
            }
            if command == RuntimeCommand::Info {
                assert_eq!(data["approval_mode"], "yolo");
            }
            if command == RuntimeCommand::Context {
                assert!(data.get("messages").is_some());
                assert!(data["system_prompt"]["pending_memory_included"] == false);
                // The breakdown the TUI draws: the prompt and the tool catalog
                // cost something even before a turn, and the conversation it
                // also prints is priced from its content blocks.
                let tokens = &data["tokens"];
                assert!(tokens["system"]["total"].as_u64().unwrap_or(0) > 0, "{tokens}");
                assert!(tokens["tools"]["count"].as_u64().unwrap_or(0) > 0, "{tokens}");
                assert!(tokens["tools"]["total"].as_u64().unwrap_or(0) > 0, "{tokens}");
                assert_eq!(tokens["messages"]["count"].as_u64(), Some(0), "{tokens}");
                assert_eq!(tokens["messages"]["total"].as_u64(), Some(0), "{tokens}");
                assert_eq!(tokens["context_window"], data["context_window"], "{tokens}");
            }
        }
        execute(
            &mut agent,
            RuntimeCommand::Autoreview,
            &["on".into()],
            true,
            Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(agent.autoreview_enabled(), Some(true));
        execute(
            &mut agent,
            RuntimeCommand::Autojudge,
            &["off".into()],
            true,
            Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(agent.autojudge_enabled(), Some(false));
        execute(
            &mut agent,
            RuntimeCommand::Agents,
            &["review".into(), "inherit".into()],
            true,
            Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(agent.runtime_agent_model_overrides()["review"], "inherit");
        agent.provider_handle().set_service_tier("off").unwrap();
        execute(&mut agent, RuntimeCommand::Fast, &[], true, Value::Null)
            .await
            .unwrap();
        assert_eq!(agent.provider_handle().service_tier().as_deref(), Some("priority"));
        execute(&mut agent, RuntimeCommand::Fast, &[], true, Value::Null)
            .await
            .unwrap();
        assert_eq!(agent.provider_handle().service_tier(), None);
        assert!(
            execute(&mut agent, RuntimeCommand::Subagent, &[], true, Value::Null)
                .await
                .is_err()
        );
        assert!(
            execute(
                &mut agent,
                RuntimeCommand::Transport,
                &["typo".into()],
                true,
                Value::Null
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn dirs_command_lists_canonical_roots_and_removes_only_the_list() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::TempDir::new().unwrap();
        let _restore = isolated_home(&home);
        let mut agent = test_agent(&home).await;

        let workspace = tempfile::TempDir::new().unwrap();
        let library = workspace.path().join("library");
        std::fs::create_dir(&library).expect("library");
        let canonical = std::fs::canonicalize(&library).expect("canonical library");
        let canonical = canonical.to_string_lossy().into_owned();

        let (data, message) = execute(
            &mut agent,
            RuntimeCommand::Dirs,
            &["add".into(), library.to_string_lossy().into_owned()],
            false,
            Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(data["additional_dirs"], json!([canonical.clone()]));
        assert!(
            message.contains("Workspace directories") && message.contains(&canonical),
            "{message}"
        );

        // A trailing separator spells the same directory, so it adds nothing.
        let (data, _) = execute(
            &mut agent,
            RuntimeCommand::Dirs,
            &["add".into(), format!("{canonical}/")],
            false,
            Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(data["additional_dirs"], json!([canonical.clone()]));

        let (data, _) = execute(&mut agent, RuntimeCommand::Dirs, &[], false, Value::Null)
            .await
            .unwrap();
        assert_eq!(data["additional_dirs"], json!([canonical.clone()]));
        assert_eq!(data["working_dir"], home.path().to_string_lossy().as_ref());

        // A path that names nothing is a clear error, not a stored root.
        let missing = workspace.path().join("missing");
        let error = execute(
            &mut agent,
            RuntimeCommand::Dirs,
            &["add".into(), missing.to_string_lossy().into_owned()],
            false,
            Value::Null,
        )
        .await
        .expect_err("a missing directory must be refused");
        assert!(error.to_string().contains("no such directory"), "{error}");

        let (data, _) = execute(
            &mut agent,
            RuntimeCommand::Dirs,
            &["remove".into(), canonical.clone()],
            false,
            Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(data["additional_dirs"], json!([]));
        assert!(library.is_dir(), "removal must leave the directory alone");
    }

    #[test]
    fn toggle_and_status_are_distinct() {
        assert_eq!(boolean_action(&[], true, true).unwrap(), Some(false));
        assert_eq!(boolean_action(&["status".into()], true, true).unwrap(), None);
        assert_eq!(boolean_action(&[], false, false).unwrap(), None);
        assert!(boolean_action(&["typo".into()], false, false).is_err());
        assert!(boolean_action(&["on".into(), "off".into()], false, false).is_err());
    }
    #[test]
    fn role_arguments_preserve_model_and_task_and_reject_unsupported_resume() {
        let args = ["--model", "openai:gpt-5", "--type", "research", "inspect", "code"].map(str::to_string);
        assert_eq!(
            role_args(&args, "swarm").unwrap(),
            (Some("openai:gpt-5".into()), "research".into(), "inspect code".into())
        );
        let args = ["openai:gpt-5", "inspect", "code"].map(str::to_string);
        assert_eq!(role_args(&args, "review").unwrap().0.as_deref(), Some("openai:gpt-5"));
        assert!(role_args(&["--model".into()], "swarm").is_err());
        assert!(role_args(&["--continue".into(), "session".into()], "swarm").is_err());
    }
}
