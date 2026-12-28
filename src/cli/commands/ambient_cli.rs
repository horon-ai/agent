//! `horon ambient` and `horon permissions`.
//!
//! A server answers over its debug socket, which is off by default. What the
//! server keeps on disk is readable without it, so only the commands that have
//! to reach the running loop need the socket.

use anyhow::Result;
use std::sync::Arc;

use crate::ambient_runner::AmbientRunnerHandle;
use crate::cli::args::PermissionsCommand;
use crate::safety::{PermissionRequest, SafetySystem};
use crate::server;
use crate::terminal_println as println;

pub enum AmbientSubcommand {
    Status,
    Log,
    Trigger,
    Stop,
}

pub async fn run_ambient_command(cmd: AmbientSubcommand) -> Result<()> {
    if answers_debug_commands().await {
        let debug_cmd = match cmd {
            AmbientSubcommand::Status => "ambient:status",
            AmbientSubcommand::Log => "ambient:log",
            AmbientSubcommand::Trigger => "ambient:trigger",
            AmbientSubcommand::Stop => "ambient:stop",
        };
        return crate::cli::debug::run_debug_command(debug_cmd, "", None, None, false).await;
    }
    let saved = || AmbientRunnerHandle::new(Arc::new(SafetySystem::new()));
    match cmd {
        AmbientSubcommand::Status => println!("{}", saved_status(&saved().status_json().await)?),
        AmbientSubcommand::Log => println!("{}", saved().log_json().await),
        AmbientSubcommand::Trigger => anyhow::bail!(needs_server("trigger")),
        AmbientSubcommand::Stop => anyhow::bail!(needs_server("stop")),
    }
    Ok(())
}

/// Whether a server is up and takes commands over its debug socket.
///
/// The socket file alone does not tell: a server creates it also when the
/// setting is off and then refuses every command, and a killed one leaves it.
async fn answers_debug_commands() -> bool {
    server::debug_control_allowed() && server::connect_socket(&server::debug_socket_path()).await.is_ok()
}

/// The saved state says nothing about a running loop or attached sessions, so
/// those two read `null` instead of a `false` and a `0` nobody measured.
fn saved_status(status: &str) -> Result<String> {
    let mut status: serde_json::Value = serde_json::from_str(status)?;
    status["loop_running"] = serde_json::Value::Null;
    status["active_user_sessions"] = serde_json::Value::Null;
    Ok(status.to_string())
}

fn needs_server(action: &str) -> String {
    let lasting = if action == "stop" {
        " To end ambient mode for good, set `enabled = false` under [ambient]: a running server follows it before its next cycle."
    } else {
        ""
    };
    format!(
        "`horon ambient {action}` has to reach the running server. Set `debug_socket = true` under [display] in config.toml, restart the server with `horon server stop`, then try again.{lasting}"
    )
}

/// List the permission requests that still wait for an answer, or answer one.
pub(crate) fn run_permissions_command(command: Option<PermissionsCommand>) -> Result<()> {
    let system = SafetySystem::new();
    let answer = match command {
        None => permissions_report(&waiting(&system)),
        Some(_) if std::env::var_os("HORON_AGENT_SESSION_ID").is_some() => {
            anyhow::bail!(
                "a person answers a permission request: run this in your own terminal, not in an agent's shell"
            )
        }
        Some(PermissionsCommand::Approve { id, note }) => decide(&system, &id, true, note)?,
        Some(PermissionsCommand::Deny { id, note }) => decide(&system, &id, false, note)?,
    };
    println!("{answer}");
    Ok(())
}

/// The requests nobody has answered. Another process may have answered one that
/// is still in the queue.
fn waiting(system: &SafetySystem) -> Vec<PermissionRequest> {
    let now = horon_agent_time::Timestamp::now();
    let mut waiting = system.pending_requests();
    waiting.retain(|request| !request.is_expired_at(now) && system.decision_for(&request.id).is_none());
    waiting
}

/// Answer the request `id`. The agent that waits for it, or the server that
/// goes on with it later, reads the answer from disk.
fn decide(system: &SafetySystem, id: &str, approved: bool, note: Option<String>) -> Result<String> {
    if let Some(earlier) = system.decision_for(id) {
        let answer = if earlier.approved { "approved" } else { "denied" };
        anyhow::bail!("{id} was already {answer} at {}", earlier.decided_at.to_rfc3339());
    }
    let Some(request) = waiting(system).into_iter().find(|request| request.id == id) else {
        anyhow::bail!("no permission request is waiting under `{id}`; `horon permissions` lists them");
    };
    let recorded = match system.record_decision(id, approved, "cli", note)? {
        crate::safety::RecordDecisionOutcome::Recorded(decision) => decision,
        crate::safety::RecordDecisionOutcome::AlreadyDecided { existing } => {
            let answer = if existing.approved { "approved" } else { "denied" };
            anyhow::bail!("{id} was already {answer} at {}", existing.decided_at.to_rfc3339());
        }
    };
    // An unreadable history turns an approval into a refusal.
    let answer = if recorded.approved { "Approved" } else { "Denied" };
    Ok(format!("{answer} {id}: {}  {}", request.action, request.description))
}

fn permissions_report(waiting: &[PermissionRequest]) -> String {
    if waiting.is_empty() {
        return "No permission request is waiting.".to_string();
    }
    let mut lines = Vec::new();
    for request in waiting {
        lines.push(format!("{}  {}  {}", request.id, request.action, request.description));
        if !request.rationale.is_empty() {
            lines.push(format!("    why: {}", request.rationale));
        }
        if let Some(expires_at) = request.expires_at {
            lines.push(format!("    expires: {}", expires_at.to_rfc3339()));
        }
    }
    lines.push(String::new());
    lines.push(
        "Answer in the client that shows the request, or with `horon permissions approve <id>` or `horon permissions deny <id>`.".to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_status_claims_nothing_about_the_running_server() {
        let status = saved_status(r#"{"enabled":true,"loop_running":false,"active_user_sessions":0}"#).unwrap();
        let status: serde_json::Value = serde_json::from_str(&status).unwrap();
        assert_eq!(status["enabled"], true);
        assert!(status["loop_running"].is_null() && status["active_user_sessions"].is_null());
    }

    #[test]
    fn a_waiting_request_is_listed_with_its_id_and_reason() {
        let request: PermissionRequest = serde_json::from_value(serde_json::json!({
            "id": "req_1", "action": "create_pull_request", "description": "Open a PR", "rationale": "tests fixed",
            "urgency": "low", "wait": true, "created_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let report = permissions_report(&[request]);
        assert!(
            report.starts_with("req_1  create_pull_request  Open a PR\n    why: tests fixed"),
            "{report}"
        );
        assert_eq!(permissions_report(&[]), "No permission request is waiting.");
    }

    #[test]
    fn a_request_is_answered_once_and_leaves_the_list() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().unwrap();
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        let server = SafetySystem::new();
        let request: PermissionRequest = serde_json::from_value(serde_json::json!({
            "id": "req_1", "action": "push", "description": "Push it", "rationale": "",
            "urgency": "low", "wait": true, "created_at": horon_agent_time::Timestamp::now().to_rfc3339()
        }))
        .unwrap();
        server.request_permission(request);

        let cli = SafetySystem::new();
        assert!(decide(&cli, "req_2", true, None).is_err());
        let answer = decide(&cli, "req_1", false, Some("not now".into())).unwrap();
        assert_eq!(answer, "Denied req_1: push  Push it");
        assert!(
            decide(&cli, "req_1", true, None)
                .unwrap_err()
                .to_string()
                .contains("already denied")
        );
        assert!(waiting(&SafetySystem::new()).is_empty());

        // The server learns of it from disk, and does not bring the request back.
        let decision = server.decision_for("req_1").unwrap();
        assert_eq!(
            (decision.approved, decision.message.as_deref()),
            (false, Some("not now"))
        );
        assert!(server.pending_requests().is_empty());
        match previous {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}
