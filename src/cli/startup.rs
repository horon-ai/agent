use anyhow::Result;
use std::process::Command as ProcessCommand;

use crate::{build, logging, server, startup_profile, storage, update};

use super::{
    args::{ApprovalsCommand, Args, Command, ProviderCommand},
    dispatch, hot_exec, output, terminal,
};

mod agent_catalog;
mod approval_grants;
mod changelog;
mod completions;
mod images;
mod provider_status;
pub(crate) mod setup;
mod stream_rule_preview;
mod tokens;

/// How long a thread that ran file or process work stays for more of it.
///
/// Such work comes in bursts a few milliseconds apart, then waits seconds for a
/// model. Between bursts the threads only hold memory, one per call that ever
/// ran at the same time, and starting one again takes well under a millisecond.
const BLOCKING_THREAD_IDLE: std::time::Duration = std::time::Duration::from_millis(200);

fn sync_output_style_from_config() {
    crate::output_style::set_emoji_enabled(crate::config::config().display.emoji);
}

/// Run a CLI process with its own runtime. Clap handles help, version and usage
/// errors during parsing, before any worker threads or TLS state are needed.
pub fn run_standalone() -> Result<()> {
    // Set but blank means unset, here and in every child: as a path it would be
    // the current directory, or a folder called ` ` in it.
    for folder in ["HORON_HOME", "HORON_AGENT_RUNTIME_DIR", "XDG_RUNTIME_DIR", "TMPDIR"] {
        if std::env::var_os(folder).is_some_and(|value| value.to_string_lossy().trim().is_empty()) {
            crate::env::remove_var(folder);
        }
    }
    let args = super::habits::parse_args();
    let mut startup = RunStartup::for_args(&args);
    run_parsed(args, &mut startup).map_err(|error| {
        let error = startup.report(error);
        if !matches!(startup, RunStartup::Silent) && output::is_closed_stdout(&error) {
            crate::logging::exit(output::CLOSED_STDOUT_EXIT);
        }
        error
    })
}

/// Before a turn starts, failures can come from profile selection, runtime
/// setup or dispatch. Once the turn owns stdout it writes its own final frame.
pub(super) enum RunStartup {
    Silent,
    Json,
    Ndjson,
}

impl RunStartup {
    fn for_args(args: &Args) -> Self {
        match args.command {
            Some(Command::Run { json: true, .. }) => Self::Json,
            Some(Command::Run { ndjson: true, .. }) => Self::Ndjson,
            _ => Self::Silent,
        }
    }

    fn report(&self, error: anyhow::Error) -> anyhow::Error {
        use std::io::Write;
        if matches!(self, Self::Silent) || output::is_closed_stdout(&error) {
            return error;
        }
        let payload = serde_json::json!({"type": "error", "message": format!("{error:#}")});
        let mut out = std::io::stdout().lock();
        let written = if matches!(self, Self::Json) {
            writeln!(out, "{payload:#}")
        } else {
            writeln!(out, "{payload}")
        };
        match written {
            Ok(()) => error,
            Err(write_error) if write_error.kind() == std::io::ErrorKind::BrokenPipe => write_error.into(),
            Err(write_error) => error.context(format!("Could not write the startup error to stdout: {write_error}")),
        }
    }
}

fn run_parsed(args: Args, startup: &mut RunStartup) -> Result<()> {
    let prints_and_exits = prints_and_exits(&args);
    if prints_and_exits {
        output::exit_when_stdout_closes();
    }
    let closed_stdout = |result: &Result<()>| prints_and_exits && result.as_ref().is_err_and(output::is_closed_stdout);
    if prepare_isolated_profile(&args)? {
        return Ok(());
    }
    if let Some(result) = offline_command(&args) {
        if closed_stdout(&result) {
            crate::logging::exit(output::CLOSED_STDOUT_EXIT);
        }
        return result;
    }
    // A provider install that loses to one already installed process-wide is the
    // intended no-op, so drop the returned handle instead of keeping it.
    drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_keep_alive(BLOCKING_THREAD_IDLE)
        .build()?;
    let result = runtime.block_on(async {
        let result = run_with_args(args, true, startup).await;
        crate::otel::flush().await;
        result
    });
    let exit_code = result.as_ref().err().and_then(|error| {
        if closed_stdout(&result) {
            Some(output::CLOSED_STDOUT_EXIT)
        } else if error.is::<super::commands::RunDeadlineExceeded>() {
            Some(124)
        } else {
            error
                .downcast_ref::<super::commands::RunInterrupted>()
                .map(super::commands::RunInterrupted::exit_code)
        }
    });
    if let Some(code) = exit_code {
        // Cancelled background workers can own Drop guards for child processes.
        runtime.shutdown_timeout(std::time::Duration::from_millis(250));
        crate::logging::exit(code);
    }
    result
}

pub async fn run() -> Result<()> {
    let args = super::habits::parse_args();
    let mut startup = RunStartup::for_args(&args);
    run_with_args(args, false, &mut startup)
        .await
        .map_err(|error| startup.report(error))
}

fn prepare_isolated_profile(args: &Args) -> Result<bool> {
    if let Some(name) = args.isolated_profile.as_deref() {
        let profile = super::launch_profile::select(name)?;
        super::launch_profile::apply(&profile)?;
        if args.show_profile {
            println!("{}", super::launch_profile::describe(&profile));
            return Ok(true);
        }
    } else if args.show_profile {
        println!("profile: none (HORON_HOME and socket environment unchanged)");
        return Ok(true);
    }
    Ok(false)
}

fn offline_command(args: &Args) -> Option<Result<()>> {
    // Keep a relative HORON_HOME anchored at launch. Only workspace files
    // should resolve against -C for these offline commands.
    let cwd = args.cwd.as_deref().map(std::path::Path::new);
    if matches!(
        args.command,
        Some(Command::Tokens { .. } | Command::Agents(_) | Command::Images(_))
    ) && args.ssh.is_none()
        && let Some(dir) = cwd
        && !dir.is_dir()
    {
        return Some(Err(anyhow::anyhow!(
            "--cwd: cannot enter {}: expected an accessible directory",
            dir.display()
        )));
    }
    match &args.command {
        Some(Command::Completions { shell }) => Some(completions::write(*shell, std::io::stdout().lock())),
        Some(Command::StreamRules { sample }) => Some(stream_rule_preview::run(sample.as_deref())),
        Some(Command::Tokens { .. }) if args.ssh.is_some() => {
            Some(Err(anyhow::anyhow!("tokens runs locally without --ssh")))
        }
        Some(Command::Tokens { text, file }) => Some(tokens::run(
            text.as_deref(),
            file.as_deref(),
            cwd,
            args.model.as_deref(),
        )),
        Some(Command::Agents(_)) if args.ssh.is_some() => {
            Some(Err(anyhow::anyhow!("agents runs locally without --ssh")))
        }
        Some(Command::Agents(agents)) => {
            crate::workspace_trust::set_cli_trust_workspace(args.trust_workspace);
            Some(agent_catalog::run(agents, cwd))
        }
        Some(Command::Changelog { .. }) if args.ssh.is_some() => {
            Some(Err(anyhow::anyhow!("changelog runs locally without --ssh")))
        }
        Some(Command::Changelog { version, json }) => Some(changelog::run(version.as_deref(), *json)),
        Some(Command::Approvals {
            action: ApprovalsCommand::Grants(grants),
        }) => Some(approval_grants::run(grants)),
        Some(Command::Images(_)) if args.ssh.is_some() => {
            Some(Err(anyhow::anyhow!("images runs locally without --ssh")))
        }
        Some(Command::Images(images)) => Some(images::run(images, cwd)),
        Some(Command::Provider(ProviderCommand::Status { json })) => Some(provider_status::run(*json)),
        Some(Command::Setup { .. }) if args.ssh.is_some() => {
            Some(Err(anyhow::anyhow!("setup runs locally without --ssh")))
        }
        Some(Command::Setup { check, yes, lsp, json }) => Some(setup::run(setup::SetupOptions {
            check: *check,
            yes: *yes,
            lsp: *lsp,
            json: *json,
        })),
        _ => None,
    }
}

async fn run_with_args(args: Args, profile_applied: bool, startup: &mut RunStartup) -> Result<()> {
    // A new version may be what the file needs, and `config` says what is wrong.
    if !matches!(
        args.command,
        Some(Command::Update | Command::InstallRelease { .. } | Command::Version { .. } | Command::Config { .. })
    ) {
        crate::config::Config::check_managed()?;
    }
    if !profile_applied && prepare_isolated_profile(&args)? {
        return Ok(());
    }
    if let Some(result) = offline_command(&args) {
        return result;
    }
    if args.ssh.is_none() {
        crate::server::hosted_tenant::confirm_before_side_effects()?;
    }
    super::home_sockets::select(&args).await?;
    crate::workspace_trust::set_cli_trust_workspace(args.trust_workspace);
    // Snapshot user-supplied provider env before provider init rewrites it.
    super::provider_init::capture_user_openrouter_model_env();
    if args.ssh.is_none() {
        // Standalone management works without provider or daemon startup.
        match args.command {
            Some(Command::Package { action }) => {
                if args.plan && matches!(&action, super::args::PackageCommand::Invoke { .. }) {
                    anyhow::bail!("package invoke cannot start an extension in plan mode");
                }
                if let Some(cwd) = &args.cwd {
                    enter_working_dir(cwd)?;
                }
                // A running daemon owns the catalog, so the command has to reach
                // the socket the rest of the CLI would use.
                if let Some(socket) = &args.socket {
                    server::set_socket_path(socket);
                }
                return super::packages::run(action).await;
            }
            Some(Command::Mcp { .. } | Command::Approvals { .. }) => {
                if let Some(cwd) = &args.cwd {
                    enter_working_dir(cwd)?;
                }
                return dispatch::run_main(args, profile_applied, startup).await;
            }
            _ => {}
        }
    }
    startup_profile::init();

    terminal::install_panic_hook();
    startup_profile::mark("panic_hook");

    logging::watchdog::set_resource_probe(horon_agent_platform::process::process_memory_facts);
    logging::init();
    startup_profile::mark("logging_init");
    crate::crash::install_panic_hook();
    // Old log pruning runs on a background thread inside logging::init(), so it
    // no longer blocks startup. Memory-event log pruning and stale `.bak`
    // recovery pruning only need to run for long-lived/interactive invocations;
    // short-lived one-shot and utility subcommands skip those extra threads.
    if should_spawn_background_maintenance(&args) {
        std::thread::Builder::new()
            .name("horon-agent-memlog-cleanup".to_string())
            .spawn(crate::memory_log::cleanup_old_memory_logs)
            .ok();
        std::thread::Builder::new()
            .name("horon-agent-session-bak-prune".to_string())
            .spawn(crate::session::prune_old_session_backups)
            .ok();
    }
    // Record which binary actually launched. Stale copies earlier on PATH (or a
    // shortcut pinned to an old install) otherwise look identical to the
    // updated launcher in logs, and keep re-offering the same update (#1626).
    logging::info(&format!(
        "horon-agent starting (version={}, exe={})",
        horon_agent_build_meta::version(),
        std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string())
    ));

    // Wire config-reload reactions without making config depend on auth/bus:
    // when the config cache reloads, invalidate the auth-status cache and
    // broadcast a models-updated event.
    sync_output_style_from_config();
    crate::config::on_config_reloaded(sync_output_style_from_config);
    crate::config::on_config_reloaded(crate::auth::AuthStatus::invalidate_cache);
    crate::config::on_config_reloaded(|| crate::bus::Bus::global().publish_models_updated());

    // Invert the legacy provider_catalog -> auth dependency: provider_catalog
    // consults registered fallback resolvers, and auth (the higher layer)
    // registers its external-CLI credential scan here.
    crate::provider_catalog::register_api_key_fallback_resolver(crate::auth::external::load_api_key_for_env);

    // Invert the legacy safety -> notifications dependency: safety raises a
    // permission request and the notifications layer (which depends on safety
    // types) delivers it via the dispatcher registered here.
    crate::safety::register_permission_notifier(|action, description, request_id| {
        crate::notifications::NotificationDispatcher::new().dispatch_permission_request(
            action,
            description,
            request_id,
        );
    });

    // Report the outcome of every recorded permission decision (approved,
    // denied, or the timeout default) through the same channels. safety keeps
    // every registered callback, so this sits beside the request notifier and
    // the resume runner's callback without displacing either. Registration is
    // guarded by a OnceLock: a second startup in the same process must not
    // deliver each decision twice.
    crate::notifications::install_default_decision_notifier();

    // Invert the legacy memory -> skill dependency: memory collects synthetic
    // entries from registered providers, and skill (the higher layer that
    // depends on MemoryEntry) registers its registry->memory adapter here.
    // The shared snapshot holds global skills only; memory retrieval is
    // process-scoped, so compose the project overlay from the process cwd
    // (issue #457 keeps session overlays out of the shared registry).
    crate::memory::register_synthetic_entry_provider(|| {
        let global = crate::skill::SkillRegistry::shared_snapshot();
        crate::skill::SkillRegistry::effective_for_working_dir(&global, None)
            .offered()
            .into_iter()
            .filter_map(|skill| match skill.as_memory_entry() {
                Ok(entry) => Some(entry),
                Err(error) => {
                    logging::warn(&format!(
                        "Skill '{}' could not be read for memory; skipping it: {error}",
                        skill.name
                    ));
                    None
                }
            })
            .collect()
    });

    // Invert the legacy server -> cli dependency for shared-server spawning: the
    // CLI owns the provider-bootstrap spawn logic and registers it here, so the
    // TUI reconnect loop can request a replacement server via server_spawn
    // without referencing cli.
    crate::server_spawn::register_default_server_spawner(Box::new(|| {
        Box::pin(async { dispatch::spawn_server(&crate::cli::provider_init::ProviderChoice::Auto, None, None).await })
    }));

    horon_agent_platform::raise_nofile_limit_best_effort(8_192);
    startup_profile::mark("nofile_limit");

    storage::harden_user_config_permissions();
    startup_profile::mark("perm_harden");

    let args = parse_and_prepare_args(args)?;
    spawn_background_update_check(&args);

    if let Err(e) = dispatch::run_main(args, profile_applied, startup).await {
        if !e.is::<super::commands::RunInterrupted>() && !output::is_closed_stdout(&e) {
            report_main_error(&e);
        }
        return Err(e);
    }

    Ok(())
}

/// Apply `--cwd`, naming the directory when it cannot be entered.
fn enter_working_dir(cwd: &str) -> Result<()> {
    std::env::set_current_dir(cwd).map_err(|error| anyhow::anyhow!("--cwd: cannot enter {cwd}: {error}"))
}

fn parse_and_prepare_args(args: Args) -> Result<Args> {
    startup_profile::mark("args_parse");

    output::set_quiet_enabled(args.quiet);

    if let Some(cwd) = &args.cwd {
        enter_working_dir(cwd)?;
        logging::info(&format!("Changed working directory to: {}", cwd));
    }

    validate_remote_working_dir(args.remote_working_dir.as_deref())?;

    if args.trace {
        crate::env::set_var("HORON_AGENT_TRACE", "1");
    }

    if let Some(ref socket) = args.socket {
        server::set_socket_path(socket);
    }

    crate::cli::proctitle::set_initial_title(&args);

    Ok(args)
}

fn validate_remote_working_dir(remote_working_dir: Option<&str>) -> Result<()> {
    if let Some(remote_working_dir) = remote_working_dir
        && !remote_working_dir_is_absolute(remote_working_dir)
    {
        anyhow::bail!("--remote-working-dir must be an absolute path");
    }
    Ok(())
}

fn remote_working_dir_is_absolute(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }

    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[1] == b':' && (bytes[2] == b'/' || bytes[2] == b'\\') && bytes[0].is_ascii_alphabetic()
}

fn spawn_background_update_check(args: &Args) {
    let check_updates = should_spawn_background_update_check(args);
    let auto_update = should_auto_install_update(args);

    if !check_updates {
        return;
    }

    if update::is_release_build() {
        std::thread::spawn(move || {
            use crate::bus::{Bus, BusEvent, ClientMaintenanceAction, SessionUpdateStatus};
            match update::check_and_maybe_update(auto_update) {
                update::UpdateCheckResult::UpdateAvailable { current, latest, .. } => {
                    logging::info(&format!("Update available: {} -> {}", current, latest));
                }
                update::UpdateCheckResult::UpdateInstalled { version, path } => {
                    // When an interactive TUI session is running, hand the switch
                    // to the app's graceful reload path (saves the input line,
                    // waits for the current turn, resumes the session) instead of
                    // exec-ing over the live UI, which visibly resets the screen.
                    if let Some(session_id) = terminal::get_current_session() {
                        logging::info(&format!(
                            "Updated to {}. Requesting graceful session reload...",
                            version
                        ));
                        Bus::global().publish(BusEvent::SessionUpdateStatus(SessionUpdateStatus::ReadyToReload {
                            session_id,
                            action: ClientMaintenanceAction::Update,
                            version,
                        }));
                        return;
                    }
                    logging::info(&format!("Updated to {}. Restarting...", version));
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let args: Vec<String> = std::env::args().skip(1).collect();
                    let exec_path = build::client_update_candidate().map(|(p, _)| p).unwrap_or(path);
                    let err = horon_agent_platform::replace_process(
                        ProcessCommand::new(&exec_path).args(&args).arg("--no-update"),
                    );
                    eprintln!("Failed to exec new binary: {}", err);
                }
                update::UpdateCheckResult::Error(e) => {
                    logging::info(&format!("Update check failed: {}", e));
                }
                update::UpdateCheckResult::NoUpdate => {}
            }
        });
    } else {
        std::thread::spawn(move || {
            use crate::bus::{Bus, BusEvent, UpdateStatus};

            let start = std::time::Instant::now();
            Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Checking));
            let status = source_update_check_status(hot_exec::check_for_updates());
            if matches!(status, UpdateStatus::Available { .. }) {
                // A checkout with local commits can never fast-forward, so the
                // pull below would always fail and surface a noisy "Update
                // diverged. Press Ctrl+Y..." card in every new session.
                // Developers with local work expect divergence; log it once
                // and stay quiet in the UI (no Available/Error cards).
                if hot_exec::local_commits_ahead_of_upstream() == Some(true) {
                    logging::info(
                        "Auto-update skipped: local commits are ahead of upstream (diverged). \
                         Merge or rebase manually when ready.",
                    );
                    Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::UpToDate));
                } else {
                    Bus::global().publish(BusEvent::UpdateStatus(status));
                    if auto_update {
                        logging::info("Update available - auto-updating...");
                        Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Installing {
                            version: "latest source".to_string(),
                        }));
                        if let Err(e) = hot_exec::run_auto_update() {
                            Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Error(e.to_string())));
                            logging::error(&format!("Auto-update failed: {}. Continuing with current version.", e));
                        }
                    } else {
                        logging::info("Update available! Run `horon-agent update` or `/reload` to update.");
                    }
                }
            } else {
                match &status {
                    UpdateStatus::Error(message) => logging::info(message),
                    UpdateStatus::Skipped { reason } => {
                        logging::info(&format!("Source update check skipped: {reason}"));
                    }
                    _ => {}
                }
                Bus::global().publish(BusEvent::UpdateStatus(status));
            }
            logging::info(&format!(
                "[TIMING] background_update_check: auto_update={}, total={}ms",
                auto_update,
                start.elapsed().as_millis()
            ));
        });
    }
}

fn source_update_check_status(result: anyhow::Result<Option<bool>>) -> crate::bus::UpdateStatus {
    use crate::bus::UpdateStatus;

    match result {
        Ok(Some(true)) => UpdateStatus::Available {
            current: horon_agent_build_meta::version().to_string(),
            latest: "latest source".to_string(),
        },
        Ok(Some(false)) => UpdateStatus::UpToDate,
        Ok(None) => UpdateStatus::Skipped {
            reason: "no upstream configured for the source checkout (local branch or detached HEAD)".to_string(),
        },
        Err(error) => UpdateStatus::Error(format!("Source update check failed: {error:#}")),
    }
}

/// Commands whose only output is what they print. The others keep a client, an
/// editor or a daemon connection, where a broken pipe is not the reader of
/// standard output.
fn prints_and_exits(args: &Args) -> bool {
    args.mode.is_none()
        && !matches!(
            args.command,
            Some(
                Command::Serve { .. }
                    | Command::Server { .. }
                    | Command::ApiBridge { .. }
                    | Command::Repl
                    | Command::Acp
                    | Command::Rpc { .. }
                    | Command::Debug { .. }
                    | Command::Ambient(_)
                    | Command::Package { .. }
            )
        )
}

fn should_spawn_background_maintenance(args: &Args) -> bool {
    matches!(
        args.command,
        None | Some(
            Command::Serve { .. }
                | Command::Server { .. }
                | Command::ApiBridge { .. }
                | Command::Repl
                | Command::Acp
                | Command::Rpc { .. }
        )
    )
}

fn should_spawn_background_update_check(args: &Args) -> bool {
    // A source checkout has no release to compare with and fetches instead, so
    // the switch is read here, before either kind of check starts.
    std::env::var_os("HORON_AGENT_NO_AUTO_UPDATE").is_none()
        && should_spawn_background_update_check_with_config(args, crate::config::config().features.check_updates)
}

fn should_spawn_background_update_check_with_config(args: &Args, check_updates: bool) -> bool {
    check_updates
        && args.ssh.is_none()
        && !args.quiet
        && !args.no_update
        // Only long-lived commands can finish an update check without the
        // process exiting or replacing itself (`horon` -> `horon-tui` exec)
        // mid-save and leaking temp files in $HORON_HOME.
        && matches!(args.command, Some(Command::Repl | Command::ApiBridge { .. }))
        && args.resume.is_none()
}

fn should_auto_install_update(args: &Args) -> bool {
    args.auto_update
}

fn report_main_error(error: &anyhow::Error) {
    let error_str = format!("{:?}", error);
    logging::error(&error_str);

    if let Some(session_id) = terminal::get_current_session() {
        output::stderr_blank_line();
        output::stderr_info("\x1b[33mTo restore this session, run:\x1b[0m");
        output::stderr_info(format!("  horon-agent --resume {}", session_id));
        output::stderr_blank_line();
    }
}

#[cfg(test)]
mod tests {
    use crate::cli::args::{Args, Command, RunModelOverrides};
    use clap::Parser;

    #[test]
    fn run_approval_flag_accepts_only_stricter_modes() {
        let parsed = Args::try_parse_from(["horon", "run", "hi", "--approval", "write"]).unwrap();
        assert!(matches!(
            parsed.command,
            Some(Command::Run { model_overrides: RunModelOverrides { approval: Some(ref mode), .. }, .. }) if mode == "write"
        ));
        for mode in ["yolo", "off", "none"] {
            assert!(Args::try_parse_from(["horon", "run", "hi", "--approval", mode]).is_err());
        }
    }

    #[test]
    fn background_update_check_skips_short_lived_and_handoff_launches() {
        let bare = Args::try_parse_from(["horon"]).unwrap();
        let one_shot = Args::try_parse_from(["horon", "run", "hi"]).unwrap();
        let repl = Args::try_parse_from(["horon", "repl"]).unwrap();
        let bridge = Args::try_parse_from(["horon", "api-bridge"]).unwrap();

        assert!(!super::should_spawn_background_update_check_with_config(&bare, true));
        assert!(!super::should_spawn_background_update_check_with_config(
            &one_shot, true
        ));
        assert!(super::should_spawn_background_update_check_with_config(&repl, true));
        assert!(super::should_spawn_background_update_check_with_config(&bridge, true));
        assert!(!super::should_spawn_background_update_check_with_config(&repl, false));
    }
}
