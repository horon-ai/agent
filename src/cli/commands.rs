#![cfg_attr(test, allow(clippy::await_holding_lock))]

use anyhow::{Context, Result};
use serde::Serialize;
use std::io::Write;
use std::net::ToSocketAddrs;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{gateway, memory, storage};

pub(super) mod a2ui_run;
mod ambient_cli;
mod auto_poke;
pub(super) mod config_cli;
mod early_commands;
mod failover_preview;
mod ndjson_state;
pub(super) mod persona_cli;
mod provider_setup;
mod report_info;
mod run_deadline;
mod session_delete;
mod session_move;
mod session_rename;
mod skills_cli;
mod thoughts;
mod tool_preview;

pub use ambient_cli::{AmbientSubcommand, run_ambient_command, run_permissions_command};
pub(crate) use session_delete::run_session_delete_command;
pub(crate) use session_move::run_session_move_command;
pub(crate) use session_rename::run_session_rename_command;

pub(crate) use super::sessions::run_session_command;
pub(super) use run_deadline::{RunDeadlineExceeded, RunInterrupted, parse_run_cost, parse_run_duration};

pub(crate) use config_cli::ConfigCommand;
pub(crate) use early_commands::{Early, run_early_command};
pub(crate) use failover_preview::run_provider_failover_command;
pub(crate) use persona_cli::PersonaCommand;
pub(crate) use provider_setup::{ProviderAddOptions, run_provider_add_command, run_provider_diagnose_command};
pub(crate) use skills_cli::run_skills_command;
pub(crate) use tool_preview::run_preview_command;

pub enum MemorySubcommand {
    List {
        scope: String,
        tag: Option<String>,
    },
    Search {
        query: String,
        semantic: bool,
    },
    Export {
        output: String,
        scope: String,
    },
    Import {
        input: String,
        scope: String,
        overwrite: bool,
    },
    Stats,
    ClearTest,
    Migrate {
        dry_run: bool,
    },
}

pub async fn run_memory_command(cmd: MemorySubcommand) -> Result<()> {
    run_memory_command_for_dir(cmd, std::env::current_dir().ok()).await
}

async fn run_memory_command_for_dir(cmd: MemorySubcommand, project_dir: Option<std::path::PathBuf>) -> Result<()> {
    use memory::{MemoryEntry, MemoryManager};

    let project_dir = project_dir.filter(|dir| !dir.as_os_str().is_empty());
    // Match agent-side memory resolution: project memory is available only when
    // the caller supplied a concrete working directory.
    let manager = match project_dir.as_ref() {
        Some(dir) => MemoryManager::new().with_project_dir(dir),
        _ => MemoryManager::new(),
    };

    match cmd {
        MemorySubcommand::List { scope, tag } => {
            let mut all_memories: Vec<MemoryEntry> = Vec::new();

            if scope == "all" || scope == "project" {
                all_memories.extend(manager.load_project_graph()?.all_memories().cloned());
            }
            if scope == "all" || scope == "global" {
                all_memories.extend(manager.load_global_graph()?.all_memories().cloned());
            }

            if let Some(tag_filter) = tag {
                all_memories.retain(|m| m.tags.contains(&tag_filter));
            }

            all_memories.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

            if all_memories.is_empty() {
                println!("No memories found.");
            } else {
                println!("Found {} memories:\n", all_memories.len());
                for entry in &all_memories {
                    let tags_str = if entry.tags.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", entry.tags.join(", "))
                    };
                    let conf = entry.effective_confidence();
                    println!(
                        "- [{}] {}{}\n  id: {} (conf: {:.0}%, accessed: {}x)",
                        entry.category,
                        entry.content,
                        tags_str,
                        entry.id,
                        conf * 100.0,
                        entry.access_count
                    );
                    println!();
                }
            }
        }

        MemorySubcommand::Search { query, semantic } => {
            if semantic {
                match crate::memory_jev::recall(&manager, &query, 20, memory::MemoryScope::All).await {
                    Ok(results) => {
                        if results.is_empty() {
                            println!("No memories found matching '{}'", query);
                        } else {
                            println!(
                                "Found {} memories matching '{}' (Jev relevance):\n",
                                results.len(),
                                query
                            );
                            for (entry, score) in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                println!(
                                    "- [{}] {}{}\n  id: {} (relevance: {:.0}%)",
                                    entry.category,
                                    entry.content,
                                    tags_str,
                                    entry.id,
                                    score * 100.0
                                );
                                println!();
                            }
                        }
                    }
                    Err(e) => {
                        // A credential or transport failure is not an empty
                        // result and must give scripts a nonzero exit status.
                        return Err(e.context("Jev memory search failed"));
                    }
                }
            } else {
                match manager.search(&query) {
                    Ok(results) => {
                        if results.is_empty() {
                            println!("No memories found matching '{}'", query);
                        } else {
                            println!("Found {} memories matching '{}' (keyword):\n", results.len(), query);
                            for entry in results {
                                let tags_str = if entry.tags.is_empty() {
                                    String::new()
                                } else {
                                    format!(" [{}]", entry.tags.join(", "))
                                };
                                println!(
                                    "- [{}] {}{}\n  id: {}",
                                    entry.category, entry.content, tags_str, entry.id
                                );
                                println!();
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Search failed: {}", e);
                    }
                }
            }
        }

        MemorySubcommand::Export { output, scope } => {
            let mut all_memories: Vec<memory::MemoryEntry> = Vec::new();

            if scope == "all" || scope == "project" {
                all_memories.extend(manager.load_project_graph()?.all_memories().cloned());
            }
            if scope == "all" || scope == "global" {
                all_memories.extend(manager.load_global_graph()?.all_memories().cloned());
            }

            let count = write_redacted_memory_export(&mut all_memories, std::path::Path::new(&output))?;
            println!("Exported {} memories to {}", count, output);
        }

        MemorySubcommand::Import {
            input,
            scope,
            overwrite,
        } => {
            if scope != "global" && project_dir.is_none() {
                anyhow::bail!("cannot import project memories without a project directory");
            }
            let content = crate::restricted_paths::read_regular_file(std::path::Path::new(&input))
                .with_context(|| format!("cannot read {input:?}"))?;
            let memories: Vec<memory::MemoryEntry> =
                serde_json::from_str(&content).with_context(|| format!("{input} is no memory export"))?;

            let mut imported = 0;
            let mut skipped = 0;

            for entry in memories {
                let entry_id = entry.id.clone();
                let result = if scope == "global" {
                    if !overwrite
                        && let Ok(graph) = manager.load_global_graph()
                        && graph.get_memory(&entry.id).is_some()
                    {
                        skipped += 1;
                        continue;
                    }
                    manager.remember_global(entry)
                } else {
                    if !overwrite
                        && let Ok(graph) = manager.load_project_graph()
                        && graph.get_memory(&entry.id).is_some()
                    {
                        skipped += 1;
                        continue;
                    }
                    manager.remember_project(entry)
                };

                result.map_err(|error| {
                    anyhow::anyhow!("failed to durably import memory {entry_id} into {scope} scope: {error}")
                })?;
                imported += 1;
            }

            println!("Imported {} memories ({} skipped)", imported, skipped);
        }

        MemorySubcommand::Stats => {
            let mut project_count = 0;
            let mut global_count = 0;
            let mut total_tags = std::collections::HashSet::new();
            let mut categories: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

            if let Ok(graph) = manager.load_project_graph() {
                project_count = graph.memory_count();
                for entry in graph.all_memories() {
                    for tag in &entry.tags {
                        total_tags.insert(tag.clone());
                    }
                    *categories.entry(entry.category.to_string()).or_default() += 1;
                }
            }

            if let Ok(graph) = manager.load_global_graph() {
                global_count = graph.memory_count();
                for entry in graph.all_memories() {
                    for tag in &entry.tags {
                        total_tags.insert(tag.clone());
                    }
                    *categories.entry(entry.category.to_string()).or_default() += 1;
                }
            }

            println!("Memory Statistics:");
            println!("  Project memories: {}", project_count);
            println!("  Global memories:  {}", global_count);
            println!("  Total:            {}", project_count + global_count);
            println!("  Unique tags:      {}", total_tags.len());
            println!("\nBy category:");
            for (cat, count) in &categories {
                println!("  {}: {}", cat, count);
            }
        }

        MemorySubcommand::ClearTest => {
            let test_dir = storage::horon_agent_dir()?.join("memory").join("test");
            if test_dir.exists() {
                let count = std::fs::read_dir(&test_dir)?.count();
                std::fs::remove_dir_all(&test_dir)?;
                println!("Cleared test memory storage ({} files)", count);
            } else {
                println!("Test memory storage is already empty");
            }
        }

        MemorySubcommand::Migrate { dry_run } => super::memory_migrate::run(dry_run)?,
    }

    Ok(())
}

pub fn run_pair_command(list: bool, revoke: Option<String>) -> Result<()> {
    let mut registry = gateway::DeviceRegistry::load();
    let style = super::output::stderr_style;
    let (bold, dim, reset) = (style("\x1b[1m"), style("\x1b[2m"), style("\x1b[0m"));
    let (cyan, green, yellow) = (style("\x1b[36m"), style("\x1b[32m"), style("\x1b[33m"));

    if list {
        if registry.devices.is_empty() {
            eprintln!("No paired devices.");
        } else {
            eprintln!("{bold}Paired devices:{reset}\n");
            for device in &registry.devices {
                let last_seen = &device.last_seen;
                eprintln!("  {cyan}{}{reset}  ({})", device.name, device.id);
                eprintln!("    Paired: {}  Last seen: {}", device.paired_at, last_seen);
                if let Some(ref apns) = device.apns_token {
                    eprintln!("    APNs: {}...", &apns[..apns.len().min(16)]);
                }
                eprintln!();
            }
        }
        return Ok(());
    }

    if let Some(ref target) = revoke {
        let before = registry.devices.len();
        registry.devices.retain(|d| d.id != *target && d.name != *target);
        if registry.devices.len() < before {
            registry.save()?;
            eprintln!("{green}✓{reset} Revoked device: {}", target);
            return Ok(());
        }
        anyhow::bail!("No paired device matches {target:?}; `horon pair --list` shows them");
    }

    let gw_config = &crate::config::config().gateway;

    if !gw_config.enabled {
        anyhow::bail!(
            "The gateway is disabled, so no device can pair. Set `enabled = true` under [gateway] in config.toml (port {}), restart the daemon with `horon server reload --force`, then run `horon pair` again",
            gw_config.port
        );
    }

    let code = registry.generate_pairing_code();
    registry.save()?;
    let connect_host = resolve_connect_host(&gw_config.bind_addr);
    let pair_uri = format!(
        "horon-agent://pair?host={}&port={}&code={}",
        connect_host, gw_config.port, code
    );

    eprintln!();
    eprintln!("  {bold}Scan with the horon-agent iOS app:{reset}\n");
    eprintln!("  {}", pair_uri);
    eprintln!();
    eprintln!(
        "  Pairing code:  {bold}{} {}{reset}   {dim}(expires in 5 minutes){reset}",
        &code[..3],
        &code[3..]
    );
    let resolved_hint = format!("{}:{}", connect_host, gw_config.port);
    let bind_hint = format!("{}:{}", gw_config.bind_addr, gw_config.port);
    eprintln!("  Connect host:  {cyan}{resolved_hint}{reset}");
    if connect_host != gw_config.bind_addr {
        eprintln!("  Bind address:  {dim}{bind_hint}{reset}");
    }

    if connect_host == gateway::UNKNOWN_CONNECT_HOST {
        eprintln!("\n  {yellow}Tip:{reset} set HORON_AGENT_GATEWAY_HOST to your reachable Tailscale hostname.");
    }

    if (gw_config.bind_addr.as_str(), gw_config.port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
        .is_none()
    {
        eprintln!("  {yellow}Warning:{reset} gateway bind address appears invalid: {bind_hint}");
    }
    eprintln!();

    Ok(())
}

pub use gateway::{detect_tailscale_dns_name, parse_tailscale_dns_name, resolve_connect_host};

#[derive(Debug, Serialize)]
struct ModelListReport {
    provider: String,
    selected_model: String,
    models: Vec<String>,
    routes: Vec<ModelListRouteReport>,
}

#[derive(Debug, Serialize)]
struct ModelListRouteReport {
    provider: String,
    model: String,
    method: String,
    available: bool,
}

pub fn run_provider_list_command(emit_json: bool) -> Result<()> {
    report_info::run_provider_list_command(emit_json)
}

pub async fn run_provider_current_command(
    choice: &super::provider_init::ProviderChoice,
    model: Option<&str>,
    emit_json: bool,
) -> Result<()> {
    report_info::run_provider_current_command(choice, model, emit_json).await
}

pub fn run_version_command(emit_json: bool) -> Result<()> {
    report_info::run_version_command(emit_json)
}

pub async fn run_usage_command(emit_json: bool) -> Result<()> {
    report_info::run_usage_command(emit_json).await
}

pub(super) fn run_stats_command(from: Option<&str>, through: Option<&str>, json: bool) -> Result<()> {
    let report = horon_agent_harness_api_server::translate::local_usage(&storage::horon_agent_dir()?, from, through)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{report}");
    }
    Ok(())
}

/// Explicitly pin the daemon's shared-server channel to an installed build.
/// Promotion and reload intentionally remain separate operations: updates may
/// advance a shared server that tracks stable, but must not overwrite a build
/// the user deliberately promoted here.
pub fn run_server_promote_command(version: Option<&str>, emit_json: bool) -> Result<()> {
    #[derive(Serialize)]
    struct ServerPromoteReport {
        version: String,
        previous: Option<String>,
        binary: String,
        promoted: bool,
        detail: String,
    }

    let version = match version {
        // `--version` prints the tag; installed builds are named without its `v`.
        Some(version) => match version.strip_prefix('v') {
            Some(bare) if !crate::build::version_binary_path(version)?.exists() => bare.to_string(),
            _ => version.to_string(),
        },
        None => crate::build::read_current_version()?
            .ok_or_else(|| anyhow::anyhow!("No current version is installed; pass an installed VERSION explicitly"))?,
    };
    let previous = crate::build::promote_version_to_shared_server(&version)?;
    let binary = crate::build::version_binary_path(&version)?;
    let promoted = previous.as_deref() != Some(version.as_str());
    let detail = if promoted {
        format!(
            "shared-server channel {} -> {}. Run `horon-agent server reload` to apply it to the running daemon.",
            previous.as_deref().unwrap_or("<unset>"),
            version
        )
    } else {
        format!(
            "shared-server channel already points to {}. Run `horon-agent server reload` if the running daemon has not applied it.",
            version
        )
    };
    let report = ServerPromoteReport {
        version,
        previous,
        binary: binary.display().to_string(),
        promoted,
        detail,
    };

    if emit_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", report.detail);
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct ServerReloadReport {
    socket: String,
    had_listener: bool,
    forced: bool,
    reloaded: bool,
    already_current: bool,
    handoff_ready: bool,
    /// Activation waits for clients and work to finish. A daemon without
    /// `idle_reload_v1` switches on its next start. Omitted for immediate reloads.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    deferred: bool,
    detail: String,
}

fn validate_server_reload_report(report: &ServerReloadReport) -> Result<()> {
    // A reload that asked the old server to hand over, and then never saw the
    // new one take the socket, did not succeed. It is the one outcome a caller
    // cannot infer from the exit status alone: until now every path here
    // returned Ok(()), and the distinction lived only inside the JSON body.
    //
    // Scope is deliberately narrow, because the comment below documents that
    // an installer may call `horon-agent server reload` unconditionally. The two
    // states that are arguably a success keep exit 0: there was nothing
    // running (`had_listener == false`), or the binary was already current
    // (`already_current`). Only the not-ready handoff, where the daemon is
    // genuinely not serving yet, reports failure.
    if report.had_listener && !report.already_current && !report.handoff_ready && !report.deferred {
        anyhow::bail!(
            "horon-agent server reload was requested but the new server never became ready: {}",
            report.detail
        );
    }
    Ok(())
}

/// Gracefully reload the running background server onto the newest binary.
///
/// This is the preferred upgrade path (issue #291): instead of killing the
/// daemon and dropping live headless/swarm sessions, we ask it to hand its
/// sessions off to a freshly exec'd server (the same path `/reload` uses).
///
/// Behavior:
/// - With `force == false` (the default), the server only reloads when it is
///   provably running older code than an available reload candidate. A server
///   already on the newest binary reports "already up to date" and does
///   nothing, which keeps an installer from downgrading a newer/dev daemon or
///   re-entering the reload-loop family (#277).
/// - With `force == true`, the server reloads unconditionally.
/// - If no server is running, this is a successful no-op so installers can call
///   it unconditionally.
///
/// `when_idle` never sends an interrupting request. A server without safe
/// deferral keeps running until its next natural start.
pub async fn run_server_reload_command(force: bool, when_idle: bool, emit_json: bool) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    let reload = run_server_reload_command_to(force, when_idle, emit_json, &mut stdout);
    if when_idle {
        return tokio::time::timeout(std::time::Duration::from_secs(5), reload)
            .await
            .map_err(|_| anyhow::anyhow!("Timed out requesting an idle reload. The server may still be running."))?;
    }
    reload.await
}

async fn run_server_reload_command_to(
    force: bool,
    when_idle: bool,
    emit_json: bool,
    stdout: &mut impl Write,
) -> Result<()> {
    use crate::protocol::ServerEvent;
    use std::time::Duration;

    let socket = crate::server::socket_path();

    let mut emit = |report: ServerReloadReport| -> Result<()> {
        let outcome = validate_server_reload_report(&report);
        if emit_json {
            serde_json::to_writer_pretty(&mut *stdout, &report)?;
            stdout.write_all(b"\n")?;
        } else if !report.detail.is_empty() {
            writeln!(stdout, "{}", report.detail)?;
        }
        // Keep printing the report above the status check so --json output is
        // byte-identical for callers that parse it.
        outcome
    };

    // No server? Nothing to reload. This is a success so an installer can call
    // `horon-agent server reload` unconditionally after swapping the binary.
    if !crate::server::has_live_listener(&socket).await {
        // Reap a stale socket left by a crashed daemon so the next launch binds
        // cleanly instead of wedging in a connect-retry loop.
        let reaped = crate::server::reap_stale_socket_if_dead(&socket).await;
        let detail = if reaped {
            "No running horon-agent server found; cleared a stale socket.".to_string()
        } else {
            "No running horon-agent server found; nothing to reload.".to_string()
        };
        return emit(ServerReloadReport {
            socket: socket.display().to_string(),
            had_listener: false,
            forced: force,
            reloaded: false,
            already_current: false,
            handoff_ready: false,
            deferred: false,
            detail,
        });
    }

    let mut client = crate::server::Client::connect().await?;

    // Before asking the (possibly older) daemon to reload, repair a stale
    // `shared-server` channel from the client side. The running server resolves
    // its reload target from that channel; if it still points at the server's
    // own old binary (the "current client, stale server" state, e.g. after a
    // no-op `/update`), a forced reload would just re-exec the same old binary.
    // Repointing shared-server -> stable when stable is strictly newer gives the
    // reload a newer binary to exec into. Never downgrades; preserves a fresher
    // shared-server pin. Best-effort: a failure here must not block the reload.
    match crate::build::repair_stale_shared_server_channel() {
        Ok(crate::build::SharedServerRepair::Repaired { repaired_to, previous }) => {
            crate::logging::info(&format!(
                "server reload: repaired stale shared-server channel {:?} -> {} before reload",
                previous, repaired_to
            ));
        }
        Ok(crate::build::SharedServerRepair::AlreadyCurrent) => {}
        Err(err) => {
            crate::logging::warn(&format!(
                "server reload: shared-server channel repair failed (continuing): {}",
                err
            ));
        }
    }

    if when_idle {
        // Probe the same connection. Older servers can silently ignore the
        // when_idle field or checkpoint a turn after a fixed deadline.
        if !client.supports_idle_reload().await? {
            return emit(ServerReloadReport {
                socket: socket.display().to_string(),
                had_listener: true,
                forced: force,
                reloaded: false,
                already_current: false,
                handoff_ready: false,
                deferred: true,
                detail: "This server lacks safe reload support. It will use the installed version on its next start."
                    .into(),
            });
        }
    } else {
        // Immediate reload is a session request and needs Subscribe (#648).
        client.subscribe().await?;
    }
    let request_id = client.reload_with_options(force, when_idle).await?;

    let mut reloading = false;
    let mut skipped = false;
    let mut deferred: Option<String> = None;

    // Drive the request to a terminal state. On a real reload the old server
    // exec's a new process, which drops this connection after it sends Done;
    // we treat a disconnect after observing Reloading as the expected handoff.
    loop {
        match client.read_event().await {
            Ok(ServerEvent::Ack { id }) if id == request_id => {}
            Ok(ServerEvent::Reloading { .. }) => {
                reloading = true;
            }
            Ok(ServerEvent::ReloadProgress { step, .. }) if step == "skip" => {
                skipped = true;
            }
            Ok(ServerEvent::ReloadProgress { step, message, .. }) if step == "deferred" => {
                deferred = Some(message);
            }
            Ok(ServerEvent::ReloadProgress { .. }) => {}
            Ok(ServerEvent::Done { id }) if id == request_id => break,
            Ok(ServerEvent::Error { id, message, .. }) if id == request_id => {
                anyhow::bail!("server reload failed: {message}");
            }
            Ok(_) => {}
            Err(e) => {
                // A disconnect mid-reload is the expected handoff; otherwise it
                // is a genuine failure.
                if reloading {
                    break;
                }
                return Err(e);
            }
        }
    }

    if skipped && !reloading {
        return emit(ServerReloadReport {
            socket: socket.display().to_string(),
            had_listener: true,
            forced: force,
            reloaded: false,
            already_current: true,
            handoff_ready: true,
            deferred: false,
            detail: "horon-agent server is already running the newest binary; no reload needed.".to_string(),
        });
    }

    if let Some(message) = deferred.filter(|_| !reloading) {
        return emit(ServerReloadReport {
            socket: socket.display().to_string(),
            had_listener: true,
            forced: force,
            reloaded: false,
            already_current: false,
            handoff_ready: false,
            deferred: true,
            detail: message,
        });
    }

    // Wait (bounded) for the freshly exec'd server to take over the socket so
    // callers know the upgrade actually landed.
    let handoff_ready = matches!(
        crate::server::await_reload_handoff(&socket, Duration::from_secs(30)).await,
        crate::server::ReloadWaitStatus::Ready
    );

    let detail = if handoff_ready {
        "horon-agent server reloaded onto the newest binary.".to_string()
    } else {
        "horon-agent server reload requested; the new server is still coming up.".to_string()
    };

    emit(ServerReloadReport {
        socket: socket.display().to_string(),
        had_listener: true,
        forced: force,
        reloaded: true,
        already_current: false,
        handoff_ready,
        deferred: false,
        detail,
    })
}

/// Stop the running background server gracefully and clear its socket.
///
/// Intended for use after an upgrade so the next launch starts the freshly
/// installed binary instead of a surviving daemon running old code (issue #291).
///
/// Steps:
/// 1. Look up the daemon owning the active socket in the server registry and
///    send it SIGTERM (the daemon has a graceful SIGTERM handler).
/// 2. Wait for the listener to go away (bounded), escalating to SIGKILL only if
///    the process refuses to exit.
/// 3. Reap any leftover stale socket so a later launch binds cleanly.
pub async fn run_server_stop_command(force: bool, emit_json: bool) -> Result<()> {
    use std::time::{Duration, Instant};

    if !force {
        let msg = "`horon-agent server stop` terminates the daemon and drops any live headless/swarm sessions. \
Prefer `horon-agent server reload` to pick up an upgrade gracefully. \
Re-run with `--force` if you really want to stop the server.";
        if emit_json {
            println!(
                "{}",
                serde_json::json!({
                    "stopped": false,
                    "force_required": true,
                    "detail": msg,
                })
            );
        } else {
            eprintln!("{msg}");
        }
        crate::logging::exit(1);
    }

    let socket = crate::server::socket_path();
    let had_listener = crate::server::has_live_listener(&socket).await;
    let server_info = crate::registry::find_server_by_socket_sync(&socket);

    #[derive(Serialize)]
    struct ServerStopReport {
        socket: String,
        had_listener: bool,
        signaled_pid: Option<u32>,
        stopped: bool,
        reaped_socket: bool,
        detail: String,
    }

    let mut signaled_pid: Option<u32> = None;
    // Unix signals the group and can escalate to a forced kill; Windows
    // terminates the tree immediately, so there is nothing to escalate.
    let mut can_escalate = false;
    let mut stopped = false;
    let detail: String;

    if let Some(info) = server_info.as_ref() {
        let pid = info.pid;
        if horon_agent_platform::is_process_running(pid) {
            // The daemon spawns detached with setsid(), so it leads its own
            // process group. Signal the group so any helper children exit too.
            match horon_agent_platform::process::request_graceful_stop(pid) {
                Ok(horon_agent_platform::process::StopRequest::Signaled) => {
                    signaled_pid = Some(pid);
                    can_escalate = true;
                    detail = format!("Sent SIGTERM to horon-agent server (pid {pid}).");
                }
                Ok(horon_agent_platform::process::StopRequest::Terminated) => {
                    signaled_pid = Some(pid);
                    detail = format!("Terminated horon-agent server (pid {pid}).");
                }
                // `horon serve &` in a script shares the script's group.
                Err(_) if horon_agent_platform::terminate_process(pid, Duration::from_secs(5)) => {
                    signaled_pid = Some(pid);
                    detail = format!("Stopped horon-agent server (pid {pid}).");
                }
                Err(e) => {
                    detail = format!("Failed to signal horon-agent server (pid {pid}): {e}");
                }
            }
        } else {
            detail = format!("Registered horon-agent server (pid {pid}) is not running.");
        }
    } else if had_listener {
        // A listener answers but no registry entry maps to it. We deliberately
        // do not guess a pid; just reap the socket below once the listener is
        // gone. (This is rare: a daemon that bound the socket but never wrote a
        // registry entry.)
        detail =
            "Found a live server socket this Horon home did not start; it may belong to another HORON_HOME.".into();
    } else {
        detail = "No running horon-agent server found.".to_string();
    }

    // Wait for the listener to disappear after signalling. Escalate to a forced
    // kill once if the daemon does not exit within the graceful window.
    if signaled_pid.is_some() || had_listener {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut escalated = false;
        loop {
            let listener_gone = !crate::server::has_live_listener(&socket).await;
            let process_gone = signaled_pid
                .map(|pid| !horon_agent_platform::is_process_running(pid))
                .unwrap_or(true);
            if listener_gone && process_gone {
                stopped = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            if can_escalate
                && !escalated
                && Instant::now() + Duration::from_secs(2) >= deadline
                && let Some(pid) = signaled_pid
                && horon_agent_platform::is_process_running(pid)
            {
                let _ = horon_agent_platform::process::force_stop_process_group(pid);
                escalated = true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    } else {
        stopped = true;
    }

    // Reap any stale socket the (now-dead) daemon left behind so the next launch
    // binds cleanly instead of wedging in a connect-retry loop.
    let reaped = crate::server::reap_stale_socket_if_dead(&socket).await;

    if emit_json {
        let report = ServerStopReport {
            socket: socket.display().to_string(),
            had_listener,
            signaled_pid,
            stopped,
            reaped_socket: reaped,
            detail: detail.clone(),
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if !detail.is_empty() {
            println!("{detail}");
        }
        if stopped && signaled_pid.is_some() {
            println!("horon-agent server stopped.");
        } else if stopped && !had_listener && signaled_pid.is_none() {
            // Nothing was running; this is still a success for an installer.
        } else if !stopped {
            println!("horon-agent server is still running or shutting down. Re-run if needed.");
        }
        if reaped {
            println!("Cleared a stale horon-agent socket.");
        }
    }
    if !stopped {
        crate::logging::exit(1);
    }
    Ok(())
}

/// Provider id for `horon-agent run --json`/`--ndjson` output.
///
/// Every direct OpenAI-compatible profile (Ollama, LM Studio, DeepSeek, custom
/// endpoints, ...) runs on the OpenRouter transport, whose `name()` is the
/// fixed slot id `openrouter`. Reporting that attributed purely local runs to
/// a paid third-party aggregator (#804). The session already records the
/// resolved route identity, so prefer it for that slot and leave every other
/// provider's established value unchanged.
fn redact_memory_entry(entry: &mut memory::MemoryEntry) {
    entry.content = crate::message::redact_secrets(&entry.content);
    for tag in &mut entry.tags {
        *tag = crate::message::redact_secrets(tag);
    }
    if !entry.search_text.is_empty() {
        entry.search_text = crate::message::redact_secrets(&entry.search_text);
    }
    if let Some(source) = &mut entry.source {
        *source = crate::message::redact_secrets(source);
    }
}

fn write_private_output_file(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;

    crate::restricted_paths::refuse_special_output(path)?;
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = horon_agent_platform::fs::no_follow_open_options();
    options.write(true).create(true).truncate(true);
    horon_agent_platform::fs::request_owner_only_mode(&mut options);
    let mut file = options.open(path)?;
    horon_agent_platform::fs::set_permissions_owner_only_file(&file)?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(())
}

fn write_redacted_memory_export(entries: &mut [memory::MemoryEntry], output: &std::path::Path) -> Result<usize> {
    for entry in entries.iter_mut() {
        redact_memory_entry(entry);
    }
    let json = serde_json::to_string_pretty(entries)?;
    write_private_output_file(output, json.as_bytes())?;
    Ok(entries.len())
}

fn run_report_provider_name(provider: &dyn crate::provider::Provider, session_provider_key: Option<&str>) -> String {
    let name = provider.name();
    if (name.eq_ignore_ascii_case("openrouter") || name.eq_ignore_ascii_case("openai"))
        && let Some(key) = session_provider_key
            .map(str::trim)
            .map(|key| key.strip_prefix("openai-compatible:").unwrap_or(key).trim())
            .filter(|key| !key.is_empty())
    {
        return key.to_string();
    }
    name.to_string()
}

mod run_jobs;
pub(super) use run_jobs::{RunLimits, run_single_message_with_agent};

use auto_poke::{
    AutoPokeStallGuard, RunAutoPokeFollowUp, build_run_auto_poke_follow_up_from_todos, run_command_auto_poke_enabled,
    run_command_auto_poke_limit_reached, run_command_auto_poke_max_turns as ndjson_auto_poke_max_turns,
    run_single_message_command_capture_with_auto_poke, run_single_message_command_plain_with_auto_poke, run_todos,
    take_run_gate_digest_if_turn_ended,
};
use ndjson_state::{NdjsonRunState, TotalUsage};

/// Whether headless `horon-agent run` should load MCP servers from `~/.horon/mcp.json`.
/// Enabled by default; set `HORON_AGENT_RUN_MCP=0` (or `false`/`off`/`no`) to skip MCP
/// registration for latency-sensitive scripting. (#390)
pub(super) fn run_command_mcp_enabled() -> bool {
    std::env::var("HORON_AGENT_RUN_MCP")
        .ok()
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            !matches!(value.as_str(), "0" | "false" | "off" | "no")
        })
        .unwrap_or(true)
}

/// Max time `horon-agent run` waits for cold-cache MCP servers to register their
/// tools before running the single turn. Override with `HORON_AGENT_RUN_MCP_WAIT_MS`
/// (0 disables the wait).
fn run_command_mcp_cold_wait() -> std::time::Duration {
    let ms = std::env::var("HORON_AGENT_RUN_MCP_WAIT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(5000);
    std::time::Duration::from_millis(ms)
}

/// Returns the set of MCP servers configured for this run that have no usable
/// cached schema yet (cold cache). Advertise-early can only pre-register tools
/// for servers whose schemas are cached, so these are the servers whose tools
/// would otherwise miss the single-turn snapshot.
fn cold_cache_mcp_servers() -> Vec<String> {
    let config = crate::mcp::McpConfig::load();
    let cache = crate::mcp::McpSchemaCache::load();
    uncached_enabled_mcp_servers(&config, &cache)
}

fn uncached_enabled_mcp_servers(config: &crate::mcp::McpConfig, cache: &crate::mcp::McpSchemaCache) -> Vec<String> {
    config
        .servers
        .iter()
        .filter(|(name, cfg)| cfg.is_enabled() && cache.tools_for(name, cfg).is_none())
        .map(|(name, _)| name.clone())
        .collect()
}

/// Bridge the cold-cache gap for `horon-agent run`: if any configured MCP server has
/// no cached schema, wait for the registry to announce its `mcp__*` tools
/// (or for the budget to elapse) so the single turn's locked tool snapshot includes
/// them. Warm caches return immediately because `cold_cache_mcp_servers` is
/// empty. (#390)
pub(super) async fn wait_for_cold_cache_mcp_tools(registry: &crate::tool::Registry) {
    use crate::tool::McpConnection;

    let cold_servers = cold_cache_mcp_servers();
    if cold_servers.is_empty() {
        return;
    }
    let budget = run_command_mcp_cold_wait();
    if budget.is_zero() {
        return;
    }
    crate::logging::info(&format!(
        "horon-agent run: waiting up to {}ms for cold-cache MCP server(s) to register tools: {}",
        budget.as_millis(),
        cold_servers.join(", ")
    ));
    // Subscribed before the first look, so a registration between the two is
    // still announced.
    let mut surface = registry.subscribe_mcp_surface();
    let registered = async {
        let covered = |server: &String| registry.mcp_settled(server);
        while !cold_servers.iter().all(covered) && surface.changed().await.is_ok() {}
    };
    if tokio::time::timeout(budget, registered).await.is_ok() {
        crate::logging::info("horon-agent run: cold-cache MCP server(s) registered tools or failed; proceeding");
    } else {
        crate::logging::warn(
            "horon-agent run: timed out waiting for cold-cache MCP server(s); \
             their tools may be missing from this run",
        );
    }
    for server in &cold_servers {
        match registry.mcp_connection(server) {
            Some(McpConnection::Connected) => {}
            Some(McpConnection::Failed(reason)) => eprintln!("Warning: this run has no tools of '{server}': {reason}"),
            _ => eprintln!(
                "Warning: this run has no tools of '{server}': MCP server '{server}' did not connect within {}s",
                budget.as_secs_f32()
            ),
        }
    }
}

pub(super) fn restore_agent_session_if_requested(
    agent: &mut crate::agent::Agent,
    resume_session: Option<&str>,
) -> Result<()> {
    if let Some(session_id) = resume_session {
        agent.restore_session_for_one_shot_run(session_id)?;
    }
    Ok(())
}

async fn run_single_message_command_ndjson(
    agent: &mut crate::agent::Agent,
    provider: std::sync::Arc<dyn crate::provider::Provider>,
    message: &str,
    deadline_elapsed: &AtomicBool,
    wakes: &mut crate::agent::ProcessWakes,
    jobs: Option<&mut run_jobs::OwnedJobs<'_>>,
) -> Result<()> {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let session_id = agent.session_id().to_string();
    let provider_name = run_report_provider_name(provider.as_ref(), agent.session_provider_key().as_deref());
    let mut stdout = std::io::stdout().lock();
    let usage_before = agent.token_usage_totals();
    let mut state = NdjsonRunState {
        session_id: Some(session_id.clone()),
        ..NdjsonRunState::default()
    };
    write_json_line(
        &mut stdout,
        &serde_json::json!({
            "type": "start",
            "session_id": session_id,
            "provider": provider_name,
            "model": provider.model(),
        }),
    )?;

    let max_turns = ndjson_auto_poke_max_turns();
    let mut next_message = message.to_string();
    let mut result: Result<()> = Ok(());
    let mut turns_completed = 0usize;
    let mut confidence_spike_challenged = false;
    let mut gate_digest_delivered = false;
    let mut stall_guard = AutoPokeStallGuard::default();
    loop {
        let turn_result = {
            let mut run_future =
                std::pin::pin!(agent.run_once_streaming_mpsc(&next_message, Vec::new(), None, event_tx.clone(),));
            let mut run_result: Option<Result<()>> = None;
            loop {
                tokio::select! {
                    result = &mut run_future, if run_result.is_none() => {
                        run_result = Some(result);
                    }
                    event = event_rx.recv() => {
                        match event {
                            Some(event) => {
                                if !deadline_elapsed.load(Ordering::Relaxed) {
                                    emit_ndjson_event(&mut stdout, &mut state, event)?;
                                }
                            }
                            None => break,
                        }
                    }
                }
                if run_result.is_some() {
                    while let Ok(event) = event_rx.try_recv() {
                        if !deadline_elapsed.load(Ordering::Relaxed) {
                            emit_ndjson_event(&mut stdout, &mut state, event)?;
                        }
                    }
                    break;
                }
            }
            run_result.unwrap_or(Ok(()))
        };

        if deadline_elapsed.load(Ordering::Relaxed) {
            return Ok(());
        }

        if let Err(err) = turn_result {
            result = Err(err);
            break;
        }
        if let Some(wake) = run_jobs::next_wake(agent, wakes).await {
            next_message = wake;
            write_json_line(
                &mut stdout,
                &serde_json::json!({ "type": "wake", "session_id": session_id, "message": next_message }),
            )?;
            continue;
        }
        turns_completed += 1;
        if !run_command_auto_poke_enabled() {
            break;
        }
        let todos = run_todos(&session_id);
        let gate_digest = take_run_gate_digest_if_turn_ended(agent.session_id(), gate_digest_delivered, &todos);
        match build_run_auto_poke_follow_up_from_todos(&todos, confidence_spike_challenged, gate_digest) {
            Some(RunAutoPokeFollowUp::GateDigest { message }) => {
                stall_guard.reset_incomplete();
                if run_command_auto_poke_limit_reached(turns_completed, max_turns) {
                    if let Some(max_turns) = max_turns {
                        eprintln!(
                            "We stopped poking after {max_turns} turn(s); some quality-review points are still open."
                        );
                    }
                    break;
                }
                gate_digest_delivered = true;
                next_message = message;
                eprintln!(
                    "We asked the agent to double-check this turn's weak points. Set HORON_AGENT_RUN_AUTO_POKE=0 to disable."
                );
                continue;
            }
            Some(RunAutoPokeFollowUp::ConfidenceSummary {
                total_todos,
                message,
                confidence_spike_challenge,
            }) => {
                stall_guard.reset_incomplete();
                if run_command_auto_poke_limit_reached(turns_completed, max_turns) {
                    if let Some(max_turns) = max_turns {
                        write_json_line(
                            &mut stdout,
                            &serde_json::json!({
                                "type": "auto_poke_stopped",
                                "session_id": session_id,
                                "completion_confidence_needs_validation": true,
                                "max_turns": max_turns,
                            }),
                        )?;
                    }
                    break;
                }
                confidence_spike_challenged |= confidence_spike_challenge;
                next_message = message;
                write_json_line(
                    &mut stdout,
                    &serde_json::json!({
                        "type": "auto_poke_confidence_summary",
                        "session_id": session_id,
                        "todos": total_todos,
                        "confidence_spike_challenge": confidence_spike_challenge,
                        "message": next_message,
                    }),
                )?;
                continue;
            }
            Some(RunAutoPokeFollowUp::Incomplete { count, message }) => {
                if stall_guard.is_stalled_incomplete(&todos) {
                    write_json_line(
                        &mut stdout,
                        &serde_json::json!({
                            "type": "auto_poke_stopped",
                            "session_id": session_id,
                            "incomplete_todos": count,
                            "reason": "stalled",
                        }),
                    )?;
                    break;
                }
                if run_command_auto_poke_limit_reached(turns_completed, max_turns) {
                    if let Some(max_turns) = max_turns {
                        write_json_line(
                            &mut stdout,
                            &serde_json::json!({
                                "type": "auto_poke_stopped",
                                "session_id": session_id,
                                "incomplete_todos": count,
                                "max_turns": max_turns,
                            }),
                        )?;
                    }
                    break;
                }
                next_message = message;
                write_json_line(
                    &mut stdout,
                    &serde_json::json!({
                        "type": "auto_poke",
                        "session_id": session_id,
                        "incomplete_todos": count,
                        "message": next_message,
                    }),
                )?;
            }
            None => break,
        }
    }

    let result = result.and_then(|()| match agent.one_shot_incomplete_failure() {
        Some(reason) => Err(anyhow::anyhow!(reason)),
        None => agent.take_structured_output().transpose(),
    });

    // A failover ends the run on another profile than it started on.
    let provider_name = run_report_provider_name(provider.as_ref(), agent.session_provider_key().as_deref());
    match result {
        Ok(structured_output) => {
            if let Some(jobs) = jobs {
                let statuses = jobs.settle(&session_id).await;
                if deadline_elapsed.load(Ordering::Relaxed) {
                    return Ok(());
                }
                for job in statuses {
                    write_json_line(
                        &mut stdout,
                        &serde_json::json!({"type":"background_job", "session_id":session_id, "job":job}),
                    )?;
                }
            }
            let mut done = serde_json::json!({
                "type": "done",
                "session_id": session_id,
                "provider": provider_name,
                "model": provider.model(),
                "text": state.text,
                "usage": state.usage,
                "total_usage": TotalUsage::since(&usage_before, &agent.token_usage_totals()),
                "upstream_provider": state.upstream_provider,
                "connection_type": state.connection_type,
                "connection_phase": state.connection_phase,
                "status_detail": state.status_detail,
            });
            if let Some(answer) = structured_output {
                done["structured_output"] = answer;
            }
            if !state.approval_requests.is_empty() {
                done["approval_requests"] = serde_json::json!(state.approval_requests);
            }
            write_json_line(&mut stdout, &done)?;
            Ok(())
        }
        Err(err) => {
            write_json_line(
                &mut stdout,
                &serde_json::json!({
                    "type": "error",
                    "session_id": session_id,
                    "provider": provider_name,
                    "model": provider.model(),
                    "message": format!("{err:#}"),
                }),
            )?;
            Err(err)
        }
    }
}

fn emit_ndjson_event(
    stdout: &mut impl Write,
    state: &mut NdjsonRunState,
    event: crate::protocol::ServerEvent,
) -> Result<()> {
    use crate::protocol::ServerEvent;

    match event {
        ServerEvent::TextDelta { text } => {
            state.append(&text);
            write_json_line(stdout, &serde_json::json!({ "type": "text_delta", "text": text }))
        }
        ServerEvent::TextReplace { text } => {
            state.text = text.clone();
            write_json_line(stdout, &serde_json::json!({ "type": "text_replace", "text": text }))
        }
        ServerEvent::TextSuffixReplace { old_text, new_text } => {
            crate::message::replace_text_suffix(&mut state.text, &old_text, &new_text);
            write_json_line(
                stdout,
                &serde_json::json!({
                    "type": "text_suffix_replace", "old_text": old_text, "new_text": new_text,
                }),
            )
        }
        ServerEvent::ToolStart { id, name } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "tool_start", "id": id, "name": name }),
        ),
        input @ ServerEvent::ToolInput { .. } => write_json_line(stdout, &serde_json::to_value(input)?),
        ServerEvent::ToolExec { id, name } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "tool_exec", "id": id, "name": name }),
        ),
        ServerEvent::ApprovalPending { request_id, action, .. } => {
            state.approval_requests.insert(request_id.clone(), action.clone());
            write_json_line(
                stdout,
                &serde_json::json!({
                    "type": "approval_required", "request_id": request_id, "tool": action,
                }),
            )
        }
        ServerEvent::ToolExit {
            id,
            exit_code,
            signal,
            backgrounded,
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "tool_exit", "id": id, "exit_code": exit_code,
                "signal": signal, "backgrounded": backgrounded,
            }),
        ),
        ServerEvent::ToolDone {
            id,
            name,
            output,
            error,
            verdict,
        } => {
            let mut line = serde_json::json!({
                "type": "tool_done",
                "id": id,
                "name": name,
                "output": output,
                "error": error,
            });
            // A call no layer judged keeps the line it had before verdicts existed.
            if let Some(verdict) = verdict {
                line["verdict"] = serde_json::json!(verdict);
            }
            write_json_line(stdout, &line)
        }
        ServerEvent::TokenUsage {
            input,
            output,
            cache_read_input,
            cache_creation_input,
        } => {
            state.usage = crate::agent::TokenUsage {
                input_tokens: input,
                output_tokens: output,
                cache_read_input_tokens: cache_read_input,
                cache_creation_input_tokens: cache_creation_input,
            };
            write_json_line(
                stdout,
                &serde_json::json!({
                    "type": "tokens",
                    "input": input,
                    "output": output,
                    "cache_read_input": cache_read_input,
                    "cache_creation_input": cache_creation_input,
                }),
            )
        }
        ServerEvent::ConnectionType { connection } => {
            state.connection_type = Some(connection.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "connection_type", "connection": connection }),
            )
        }
        event @ (ServerEvent::FailoverSwitched { .. } | ServerEvent::RetryRollback { .. }) => {
            state.discard_attempt(&event);
            write_json_line(stdout, &event)
        }
        ServerEvent::ConnectionPhase { phase } => {
            state.connection_phase = Some(phase.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "connection_phase", "phase": phase }),
            )
        }
        ServerEvent::StatusDetail { detail } => {
            state.status_detail = Some(detail.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "status_detail", "detail": detail }),
            )
        }
        ServerEvent::MessageEnd { stop_reason } => {
            state.keep_attempt(stop_reason.as_deref());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "message_end", "stop_reason": stop_reason }),
            )
        }
        ServerEvent::UpstreamProvider { provider } => {
            state.upstream_provider = Some(provider.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "upstream_provider", "provider": provider }),
            )
        }
        ServerEvent::SessionId { session_id } => {
            state.session_id = Some(session_id.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "session", "session_id": session_id }),
            )
        }
        ServerEvent::Compaction {
            trigger,
            pre_tokens,
            messages_dropped,
            post_tokens,
            tokens_saved,
            duration_ms,
            messages_compacted,
            summary_chars,
            active_messages,
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "compaction",
                "trigger": trigger,
                "pre_tokens": pre_tokens,
                "messages_dropped": messages_dropped,
                "post_tokens": post_tokens,
                "tokens_saved": tokens_saved,
                "duration_ms": duration_ms,
                "messages_compacted": messages_compacted,
                "summary_chars": summary_chars,
                "active_messages": active_messages,
            }),
        ),
        ServerEvent::MemoryInjected {
            count,
            prompt_chars,
            computed_age_ms,
            ..
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "memory_injected",
                "count": count,
                "prompt_chars": prompt_chars,
                "computed_age_ms": computed_age_ms,
            }),
        ),
        ServerEvent::Interrupted => write_json_line(stdout, &serde_json::json!({ "type": "interrupted" })),
        ServerEvent::SoftInterruptInjected {
            content,
            display_role,
            point,
            tools_skipped,
            client_ids,
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "soft_interrupt_injected",
                "content": content,
                "display_role": display_role,
                "point": point,
                "tools_skipped": tools_skipped,
                "client_ids": client_ids,
            }),
        ),
        ServerEvent::BatchProgress { progress } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "batch_progress", "progress": progress }),
        ),
        ServerEvent::Error {
            message,
            retry_after_secs,
            ..
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "error",
                "message": message,
                "retry_after_secs": retry_after_secs,
            }),
        ),
        ServerEvent::A2uiEnvelope {
            sequence,
            envelope,
            fallback_text,
            ..
        } => a2ui_run::emit_ndjson_a2ui(stdout, sequence, &envelope, fallback_text.as_deref()),
        ServerEvent::Ack { .. } | ServerEvent::Done { .. } | ServerEvent::Pong { .. } => Ok(()),
        _ => Ok(()),
    }
}

pub(super) fn write_json_line(stdout: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *stdout, value)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

pub(super) async fn run_model_command(
    choice: &super::provider_init::ProviderChoice,
    model: Option<&str>,
    emit_json: bool,
    verbose: bool,
    filter: &super::args::ModelListFilter,
) -> Result<()> {
    if filter.refresh || filter.profile.is_some() || filter.search.is_some() {
        return model_catalog::run(filter, emit_json, verbose).await;
    }
    let provider = super::provider_init::init_provider_quiet(choice, model).await?;

    let routes = provider.model_routes();
    let filtered_routes = filter_cli_model_routes_for_choice(choice, &routes);
    let models = if filtered_routes.len() == routes.len() {
        collect_cli_model_names(&routes, provider.available_models_display())
    } else {
        collect_cli_model_names(&filtered_routes, Vec::new())
    };

    if models.is_empty() {
        anyhow::bail!(
            "No models found for provider '{}'. Check credentials or try a different --provider.",
            provider.name()
        );
    }

    if emit_json {
        let report = ModelListReport {
            provider: report_info::resolved_provider_name(provider.as_ref()),
            selected_model: provider.model(),
            models,
            routes: filtered_routes
                .iter()
                .map(|route| ModelListRouteReport {
                    provider: cli_route_provider_display(&route.provider, &route.api_method),
                    model: route.model.clone(),
                    method: cli_api_method_display(&route.api_method),
                    available: route.available,
                })
                .collect(),
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if verbose {
            println!("Provider: {}", report_info::resolved_provider_name(provider.as_ref()));
            println!("Selected model: {}", provider.model());
            println!("Available models: {}", models.len());
            println!();
        }
        for model in models {
            println!("{}", model);
        }
    }

    Ok(())
}

mod model_catalog;
mod model_routes;
use model_routes::*;

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
