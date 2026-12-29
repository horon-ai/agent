//! Runtime-backed slash command execution. No command becomes an agent prompt.
use crate::agent::Agent;
use crate::i18n::in_language;
use anyhow::{Result, bail};
use horon_agent_harness_api::RuntimeCommand;
use horon_agent_tool_types::Language;
use serde_json::{Value, json};

pub(super) mod mcp;
mod model_preset;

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

/// `500000`, `500k` or `2m` tokens.
fn token_budget(word: &str) -> Option<u64> {
    let word = word.to_ascii_lowercase();
    let (digits, unit) = match word.strip_suffix(['k', 'm']) {
        Some(digits) if word.ends_with('k') => (digits, 1_000),
        Some(digits) => (digits, 1_000_000),
        None => (word.as_str(), 1),
    };
    let Ok(count) = digits.parse::<u64>() else {
        return None;
    };
    count.checked_mul(unit)
}

/// The commits `word` names and how to read them: a range such as `main..`, or
/// one commit by its hash. `None` for any other word.
fn named_commits(word: &str) -> Option<String> {
    // The reviewer pastes it into a command.
    let plain = |c: char| c.is_ascii_alphanumeric() || "._/@^~-".contains(c);
    if word.starts_with('-') || !word.chars().all(plain) {
        return None;
    }
    let Some((from, to)) = word.split_once("..") else {
        let hash = (7..=64).contains(&word.len())
            && word.chars().all(|c| c.is_ascii_hexdigit())
            && word.contains(|c: char| c.is_ascii_digit());
        return hash.then(|| format!("the commit {word}: `git show {word}` shows it"));
    };
    let to = to.strip_prefix('.').unwrap_or(to);
    // `../lib`, `src/../lib` and a word before an ellipsis are not ranges.
    let words =
        from.is_empty() || from.ends_with('/') || to.starts_with('/') || to.contains("..") || word.ends_with("...");
    (!words).then(|| {
        format!(
            "the commits {from}..{to}: `git log --stat {from}..{to}` lists them and `git diff {from}...{to}` shows what they change together"
        )
    })
}

/// The task of a reviewer. `request` may start with a pull request, as `pr://12`
/// or `#12`, or with commits, as `main..` or a hash; the rest is what the user
/// wants looked at.
pub(super) fn review_prompt(request: &str) -> String {
    let (first, rest) = request.split_once(char::is_whitespace).unwrap_or((request, ""));
    let number = first.strip_prefix('#').filter(|number| number.parse::<u64>().is_ok());
    let pull = number.map(|number| format!("pr://{number}")).or_else(|| {
        first
            .starts_with("pr://")
            .then(|| first.trim_end_matches('/').to_string())
    });
    let named = pull
        .map(|pull| format!("the pull request {pull}: `read {pull}` shows its text, checks and comments, and `read {pull}/diff` its changes"))
        .or_else(|| named_commits(first));
    let (change, focus) = match named {
        Some(named) => (format!("{named}. The checked-out files can differ from it"), rest.trim()),
        None => (
            "the staged, unstaged and untracked changes of this working tree or, when there are none, the commits of this branch that its base branch lacks".to_string(),
            request.trim(),
        ),
    };
    let focus = if focus.is_empty() {
        String::new()
    } else {
        format!(" The user wants you to look at: {focus}")
    };
    format!(
        "Review {change}. Read the code around each change and its callers, not only the diff. Look for wrong results, regressions, security holes, lost data and missing tests. Do not edit files.{focus}\n\nReport only defects that this change introduces and that you confirmed in the code, the worst first, one per line: `[P0] path:line: what breaks, and for which input`. P0 stops everyone, P1 has to be fixed before merging, P2 should be fixed, P3 is minor. Leave out style and praise. End with `Verdict: correct` or `Verdict: needs changes`."
    )
}

/// Runs `command` for a session whose clients can be shown an approval it needs,
/// also before the first turn has made the session reachable.
pub(super) async fn execute_reachable(
    agent: &mut Agent,
    command: RuntimeCommand,
    args: &[String],
    swarm_enabled: bool,
    members: &std::sync::Arc<tokio::sync::RwLock<std::collections::HashMap<String, super::SwarmMember>>>,
) -> Result<(Value, String)> {
    let session_id = agent.session_id().to_string();
    if super::state::session_event_sink(&session_id).is_none() {
        super::session_event_fanout_sender(session_id, std::sync::Arc::clone(members));
    }
    execute(agent, command, args, swarm_enabled, Value::Null).await
}

/// No turn waits for this approval, so the answer alone starts nothing.
pub(super) fn ask_then_repeat(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<crate::tool::approval_subject::QueuedToolApproval>() {
        Some(queued) => anyhow::anyhow!(
            "Approval mode asks before a helper session starts. Allow request {}, then send the command again. Nothing was started.",
            queued.request_id
        ),
        None => error,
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
            if let Some(model) = explicit_model.as_deref() {
                crate::config::Managed::current().worker_model(role, model)?;
            }
            let prompt = match command {
                RuntimeCommand::Review => review_prompt(&requested),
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
            // Before the spawn: a short job can end before its id is known here.
            let events = crate::bus::Bus::global().subscribe();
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
                .await
                .map_err(ask_then_repeat)?;
            let metadata = output
                .metadata
                .ok_or_else(|| anyhow::anyhow!("Spawn returned no structured session metadata"))?;
            if let Some(child) = metadata["session_id"].as_str() {
                let title = match command {
                    RuntimeCommand::Review => "Review",
                    RuntimeCommand::Judge => "Judgement",
                    _ => "Work",
                };
                tokio::spawn(super::child_reports::report_back(
                    events,
                    agent.session_id().to_string(),
                    child.to_string(),
                    title,
                ));
            }
            return Ok((
                json!({"spawned_session_id": metadata["session_id"], "role": role, "model": model}),
                format!("{}. Its report comes here when it is done.", output.output),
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
        RuntimeCommand::ModelPreset => return model_preset::execute(agent, args),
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
            json!({
                "enabled": agent.autoreview_enabled().unwrap_or(config.autoreview.enabled),
                "default_enabled": config.autoreview.enabled,
            })
        }
        RuntimeCommand::Advisor => {
            let configured = config.advisor.enabled;
            if let Some(enabled) = boolean_action(args, agent.advisor_enabled().unwrap_or(configured), false)? {
                agent.choose_advisor(enabled)?;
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
            let answer = crate::plan_mode::command(agent.session_id(), args)?;
            if crate::plan_mode::command_mutates_state(args) {
                crate::plan_mode::save(agent.session_id());
            }
            return Ok(answer);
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
        RuntimeCommand::Loop => return super::session_resources::loop_command::command(agent.session_id(), args),
        RuntimeCommand::Goal => {
            let lang = crate::i18n::effective_language_for_session(agent.session_id());
            let usage = || goal_usage(lang);
            let working_dir = agent.working_dir().map(std::path::Path::new);
            let goal = match args {
                [] => match crate::goal::load_attached_goal(agent.session_id(), working_dir)? {
                    Some(goal) => goal,
                    None => bail!("{} {}", no_goal(lang), usage()),
                },
                [budget, title @ ..] => match token_budget(budget) {
                    Some(0) => bail!(in_language!(
                        lang,
                        "Goal token budget must be greater than zero.",
                        "목표의 토큰 예산은 0보다 커야 합니다.",
                        "目標のトークン予算は 0 より大きくしてください。",
                        "目标的令牌预算必须大于 0。",
                        "El presupuesto de tokens del objetivo debe ser mayor que cero.",
                    )),
                    Some(budget) if !title.is_empty() => {
                        if let Some(existing) = crate::goal::load_attached_goal(agent.session_id(), working_dir)?
                            .filter(|goal| goal.status.is_resumable())
                        {
                            let title = &existing.title;
                            bail!(in_language!(
                                lang,
                                "This session already has the goal \"{title}\". Ask the agent to complete or abandon it first.",
                                "이 세션에는 이미 목표 \"{title}\"이(가) 설정되어 있습니다. 먼저 완료하거나 중단해 달라고 요청하세요.",
                                "このセッションには既に目標 \"{title}\" があります。先に完了または中止を依頼してください。",
                                "此会话已有目标“{title}”。请先让代理完成或放弃它。",
                                "Esta sesión ya tiene el objetivo \"{title}\". Pide primero al agente que lo complete o lo abandone.",
                            ));
                        }
                        crate::goal::start_session_goal(agent.session_id(), working_dir, title.join(" "), budget)?
                    }
                    _ => bail!(usage()),
                },
            };
            return Ok((
                serde_json::to_value(&goal)?,
                crate::goal::render_goal_detail_in(&goal, lang),
            ));
        }
        RuntimeCommand::Dirs => {
            let lang = crate::i18n::effective_language_for_session(agent.session_id());
            let (action, targets) = match args {
                [] => ("list", &[][..]),
                [arg] if matches!(arg.as_str(), "list" | "status" | "show") => ("list", &[][..]),
                [verb, targets @ ..] if matches!(verb.as_str(), "add" | "remove" | "rm") && !targets.is_empty() => {
                    (verb.as_str(), targets)
                }
                _ => bail!(in_language!(
                    lang,
                    "Usage: /dirs [list | add <path> | remove <path>]",
                    "사용법: /dirs [list | add <경로> | remove <경로>]",
                    "使い方: /dirs [list | add <パス> | remove <パス>]",
                    "用法：/dirs [list | add <路径> | remove <路径>]",
                    "Uso: /dirs [list | add <ruta> | remove <ruta>]",
                )),
            };
            // The words of a path with spaces arrive apart, quoted or not.
            let whole = targets.join(" ");
            let whole = whole.trim_matches(['"', '\'']).to_string();
            let known = agent.additional_dirs();
            let targets = if std::path::Path::new(&whole).is_dir() || known.contains(&whole) {
                vec![whole]
            } else {
                targets.to_vec()
            };
            for target in &targets {
                if action == "add" {
                    if let Err(err) = agent.add_additional_dir(target) {
                        if let Some(dir_err) = err.downcast_ref::<crate::workspace_dirs::DirError>() {
                            bail!(localized_dir_error(lang, dir_err));
                        }
                        return Err(err);
                    }
                } else if !agent.remove_additional_dir(target)? {
                    bail!(in_language!(
                        lang,
                        "{target} is not one of this session's additional directories. `/dirs` lists them.",
                        "{target}은(는) 이 세션의 추가 디렉터리가 아닙니다. `/dirs`로 목록을 볼 수 있습니다.",
                        "{target} はこのセッションの追加ディレクトリではありません。`/dirs` で一覧できます。",
                        "{target} 不是此会话的附加目录。使用 `/dirs` 查看列表。",
                        "{target} no es un directorio adicional de esta sesión. `/dirs` los lista.",
                    ));
                }
            }
            let data = json!({"working_dir": agent.working_dir(), "additional_dirs": agent.additional_dirs()});
            return Ok((data, dirs_report(lang, agent.working_dir(), &agent.additional_dirs())));
        }
        RuntimeCommand::Transport => {
            let provider = agent.provider_handle();
            match args {
                [] => {}
                [arg] if matches!(arg.as_str(), "status" | "show") => {}
                [transport] if matches!(transport.as_str(), "auto" | "https" | "websocket") => {
                    let configured = config.provider.openai_transport.as_deref();
                    crate::config::Managed::current()
                        .keep("provider.openai_transport", configured != Some(transport.as_str()))?;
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
                agent.set_service_tier(tier)?;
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
        && let Some((provider, name)) = first.split_once(':')
        && !name.is_empty()
        && (crate::config::config().providers.contains_key(provider)
            || crate::provider_catalog::openai_compatible_profile_by_id(provider).is_some()
            || matches!(
                provider,
                "openai"
                    | "claude"
                    | "anthropic"
                    | "openrouter"
                    | "gemini"
                    | "copilot"
                    | "cursor"
                    | "bedrock"
                    | "azure"
                    | "grok"
            ))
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

fn no_goal(lang: Language) -> String {
    in_language!(
        lang,
        "This session has no goal.",
        "이 세션에는 목표가 없습니다.",
        "このセッションには目標がありません。",
        "此会话没有目标。",
        "Esta sesión no tiene ningún objetivo.",
    )
}

fn goal_usage(lang: Language) -> String {
    in_language!(
        lang,
        "Usage: /goal <token-budget> <objective>, such as `/goal 500k make every test pass`; /goal shows the goal",
        "사용법: /goal <토큰 예산> <목표>. 예: `/goal 500k 모든 테스트를 통과시켜`. /goal은 지금 목표를 보여 줍니다",
        "使い方: /goal <トークン予算> <目標>。例: `/goal 500k すべてのテストを通す`。/goal で現在の目標を表示",
        "用法：/goal <token 预算> <目标>，例如 `/goal 500k 让所有测试通过`；/goal 显示当前目标",
        "Uso: /goal <presupuesto-de-tokens> <objetivo>, por ejemplo `/goal 500k que pasen todas las pruebas`; /goal muestra el objetivo",
    )
}

/// The `/dirs` listing: the session's working directory, then its extra roots.
fn dirs_report(lang: Language, working_dir: Option<&str>, directories: &[String]) -> String {
    let mut report = in_language!(
        lang,
        "## Workspace directories\n\n",
        "## 워크스페이스 디렉터리\n\n",
        "## ワークスペースディレクトリ\n\n",
        "## 工作区目录\n\n",
        "## Directorios del workspace\n\n",
    );
    if let Some(dir) = working_dir {
        report.push_str(&in_language!(
            lang,
            "- `{dir}` (working directory)\n",
            "- `{dir}` (작업 디렉터리)\n",
            "- `{dir}` (作業ディレクトリ)\n",
            "- `{dir}`（工作目录）\n",
            "- `{dir}` (directorio de trabajo)\n",
        ));
    }
    for directory in directories {
        report.push_str(&format!("- `{directory}`\n"));
    }
    if directories.is_empty() {
        report.push_str(&in_language!(
            lang,
            "No additional directories.\n",
            "추가한 디렉터리가 없습니다.\n",
            "追加ディレクトリはありません。\n",
            "没有附加目录。\n",
            "No hay directorios adicionales.\n",
        ));
    }
    report.push_str(&in_language!(
        lang,
        "\nAdd one with `/dirs add <path>` or remove one with `/dirs remove <path>`; a root is workspace context, not an approval grant.\n",
        "\n`/dirs add <경로>`로 추가하고 `/dirs remove <경로>`로 뺍니다. 추가해도 승인이 필요한 작업은 그대로 승인을 받습니다.\n",
        "\n`/dirs add <パス>` で追加し、`/dirs remove <パス>` で外します。追加しても承認は省かれません。\n",
        "\n使用 `/dirs add <路径>` 添加，`/dirs remove <路径>` 移除；添加目录并不等于授予批准。\n",
        "\nAgrega uno con `/dirs add <ruta>` o quítalo con `/dirs remove <ruta>`; agregarlo no concede aprobaciones.\n",
    ));
    report
}

fn skills_report(data: &Value) -> String {
    let mut report = String::from("## Loaded skills\n\n");
    let loaded = data["skills"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if loaded.is_empty() {
        report.push_str(&format!(
            "No skills loaded. Add skills under `{}` or the workspace `.horon/skills`.\n",
            crate::storage::home_file("skills/<name>/SKILL.md")
        ));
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
    for file in data["unusable"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        report.push_str(&format!(
            "- Not used: `{}`: {}\n",
            file["path"].as_str().unwrap_or(""),
            file["reason"].as_str().unwrap_or("")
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

fn localized_dir_error(lang: Language, err: &crate::workspace_dirs::DirError) -> String {
    match err {
        crate::workspace_dirs::DirError::Empty => in_language!(
            lang,
            "a directory path is required",
            "디렉터리 경로가 필요합니다.",
            "ディレクトリパスが必要です。",
            "需要目录路径。",
            "se requiere una ruta de directorio.",
        ),
        crate::workspace_dirs::DirError::NotFound(path) => in_language!(
            lang,
            "{path}: no such directory",
            "{path}: 해당 디렉터리가 없습니다.",
            "{path}: そのディレクトリは存在しません。",
            "{path}：目录不存在。",
            "{path}: no existe ese directorio.",
        ),
        crate::workspace_dirs::DirError::NotADirectory(path) => in_language!(
            lang,
            "{path}: not a directory",
            "{path}: 디렉터리가 아닙니다.",
            "{path}: ディレクトリではありません。",
            "{path}：不是目录。",
            "{path}: no es un directorio.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_review_names_the_pull_request_or_the_working_tree() {
        for request in ["pr://12 the parser", "#12 the parser", "pr://12/ the parser"] {
            let prompt = review_prompt(request);
            assert!(prompt.contains("`read pr://12/diff`"), "{request}: {prompt}");
            assert!(prompt.contains("look at: the parser\n"), "{request}: {prompt}");
        }
        let elsewhere = review_prompt("pr://horon-ai/agent/7");
        assert!(elsewhere.contains("`read pr://horon-ai/agent/7/diff`") && !elsewhere.contains("look at:"));
        let local = review_prompt("#parser names");
        assert!(
            local.contains("working tree") && local.contains("look at: #parser names\n"),
            "{local}"
        );
    }

    #[test]
    fn a_review_names_the_commits_of_a_range_or_a_hash() {
        for (request, read) in [
            ("main.. the parser", "`git diff main...`"),
            ("main... the parser", "look at: main... the parser\n"),
            ("origin/dev...HEAD~1 the parser", "`git log --stat origin/dev..HEAD~1`"),
            ("1a2b3c4 the parser", "`git show 1a2b3c4`"),
        ] {
            let prompt = review_prompt(request);
            assert!(prompt.contains(read), "{request}: {prompt}");
            assert!(prompt.contains("the parser\n"), "{request}: {prompt}");
        }
        // Words of a focus, some of which only look like commits.
        for request in [
            "../lib",
            "src/../lib",
            "everything...",
            "defaced",
            "a..b;reboot",
            "--all..x",
        ] {
            let prompt = review_prompt(request);
            assert!(
                prompt.contains("working tree") && prompt.contains(&format!("look at: {request}\n")),
                "{request}: {prompt}"
            );
        }
    }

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
        fn clear_service_tier(&self) {
            *self.tier.lock().unwrap() = None;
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

    struct SessionLangGuard(String);
    impl SessionLangGuard {
        fn set(session_id: &str, lang: Language) -> Self {
            crate::i18n::set_session_language_override(
                session_id,
                Some(horon_agent_tool_types::LanguageSetting::Explicit(lang)),
            );
            Self(session_id.to_string())
        }
    }
    impl Drop for SessionLangGuard {
        fn drop(&mut self) {
            crate::i18n::set_session_language_override(&self.0, None);
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn runtime_commands_read_actual_state_without_inference() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::TempDir::new().unwrap();
        let _restore = isolated_home(&home);
        let mut agent = test_agent(&home).await;
        let _lang = SessionLangGuard::set(agent.session_id(), Language::En);
        let goal_args = ["1200".into(), "Ship a fix".into()];
        // Words with no budget were answered with a number parser's own error.
        for wrong in [&[][..], &["fix".into(), "it".into()], &["200k".into()]] {
            let error = execute(&mut agent, RuntimeCommand::Goal, wrong, false, Value::Null)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("/goal <token-budget> <objective>"), "{wrong:?}: {error}");
        }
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
        let (shown, _) = execute(&mut agent, RuntimeCommand::Goal, &[], false, Value::Null)
            .await
            .unwrap();
        assert_eq!(shown["title"], "Ship a fix");
        assert_eq!(
            [token_budget("500k"), token_budget("2M"), token_budget("k")],
            [Some(500_000), Some(2_000_000), None]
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
                assert_eq!(tokens["tools"]["total"], tokens["tools"]["eager"], "{tokens}");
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
        for (choice, tier) in [("on", Some("priority")), ("off", None)] {
            execute(&mut agent, RuntimeCommand::Fast, &[choice.into()], true, Value::Null)
                .await
                .unwrap();
            let mut next = test_agent(&home).await;
            next.provider_handle().set_service_tier("flex").unwrap();
            next.restore_session(agent.session_id()).unwrap();
            assert_eq!(next.provider_handle().service_tier().as_deref(), tier, "{choice}");
            assert_eq!(next.advisor_enabled(), Some(false));
            agent = next;
        }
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
        let _lang = SessionLangGuard::set(agent.session_id(), Language::En);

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

        // A client splits the command at its spaces.
        let spaced = workspace.path().join("my library");
        std::fs::create_dir(&spaced).expect("spaced");
        let spaced = std::fs::canonicalize(&spaced).expect("canonical spaced");
        let words = |verb: &str| -> Vec<String> {
            format!("{verb} \"{}\"", spaced.display())
                .split_whitespace()
                .map(str::to_string)
                .collect()
        };
        for (verb, count) in [("add", 2), ("remove", 1)] {
            let (data, _) = execute(&mut agent, RuntimeCommand::Dirs, &words(verb), false, Value::Null)
                .await
                .unwrap();
            assert_eq!(data["additional_dirs"].as_array().map(Vec::len), Some(count));
        }
        let gone = execute(&mut agent, RuntimeCommand::Dirs, &words("remove"), false, Value::Null).await;
        assert!(gone.is_err(), "nothing was removed");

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

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn localized_commands_answer_in_session_reply_language_while_schedule_tool_stays_english() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::TempDir::new().unwrap();
        let _restore = isolated_home(&home);
        crate::config::Config::invalidate_cache();
        let mut agent = test_agent(&home).await;
        let _lang = SessionLangGuard::set(agent.session_id(), Language::Ko);

        // `/goal`: usage, created detail, and duplicate-goal error in Korean.
        let usage = execute(&mut agent, RuntimeCommand::Goal, &[], false, Value::Null)
            .await
            .unwrap_err()
            .to_string();
        assert!(usage.contains("사용법: /goal"), "{usage}");
        let (_, created) = execute(
            &mut agent,
            RuntimeCommand::Goal,
            &["500k".into(), "테스트 통과".into()],
            false,
            Value::Null,
        )
        .await
        .unwrap();
        assert!(
            created.contains("# 목표: 테스트 통과") && created.contains("**토큰 예산:** 500000"),
            "{created}"
        );
        let dup = execute(
            &mut agent,
            RuntimeCommand::Goal,
            &["100k".into(), "중복".into()],
            false,
            Value::Null,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(dup.contains("이미 목표"), "{dup}");

        // `/dirs`: list, usage, and missing-directory error in Korean.
        let (_, dirs_msg) = execute(&mut agent, RuntimeCommand::Dirs, &[], false, Value::Null)
            .await
            .unwrap();
        assert!(dirs_msg.contains("## 워크스페이스 디렉터리"), "{dirs_msg}");
        let bad_dir = execute(
            &mut agent,
            RuntimeCommand::Dirs,
            &["add".into(), home.path().join("nope").to_string_lossy().into_owned()],
            false,
            Value::Null,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(bad_dir.contains("디렉터리가 없습니다"), "{bad_dir}");

        // `/trim`: status, apply, and error branches in Korean.
        let (_, trim_on) = execute(&mut agent, RuntimeCommand::Trim, &["apply".into()], false, Value::Null)
            .await
            .unwrap();
        assert!(trim_on.contains("트리밍을 켰습니다"), "{trim_on}");
        let trim_err = execute(
            &mut agent,
            RuntimeCommand::Trim,
            &["apply".into(), "10".into()],
            false,
            Value::Null,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(trim_err.contains("트리밍 한도는"), "{trim_err}");

        // `/memory`: bare command on default `off` backend and error branches in Korean.
        let (_, bare_mem) = agent.handle_memory_command(&[]).await.unwrap();
        assert!(bare_mem.contains("저장된 메모리가 없습니다"), "{bare_mem}");
        let bad_mem = agent
            .handle_memory_command(&["backend".into(), "bogus".into()])
            .await
            .unwrap_err()
            .to_string();
        assert!(bad_mem.contains("알 수 없는 메모리 백엔드"), "{bad_mem}");

        // `ScheduleTool`'s `describe_repeat` stays English while `/loop`'s `describe_repeat_in` localizes.
        let repeat = crate::ambient::Repeat::new(
            horon_agent_time::Duration::minutes(10),
            horon_agent_time::Timestamp::now(),
            None,
        );
        let en_repeat = crate::tool::ambient::describe_repeat(&repeat, agent.session_id());
        let ko_repeat = crate::tool::ambient::describe_repeat_in(&repeat, agent.session_id(), Language::Ko);
        assert!(en_repeat.contains("every 10m, until "), "{en_repeat}");
        assert!(
            ko_repeat.contains("10m마다") && ko_repeat.contains("까지"),
            "{ko_repeat}"
        );
    }
}
