//! `horon ambient` and `horon permissions`.
//!
//! A server answers over its debug socket, which is off by default. What the
//! server keeps on disk is readable without it, so only the commands that have
//! to reach the running loop need the socket.

use anyhow::Result;
use std::sync::Arc;

use crate::ambient_runner::AmbientRunnerHandle;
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

/// List the permission requests that still wait for an answer.
pub fn run_permissions_command() -> Result<()> {
    let now = horon_agent_time::Timestamp::now();
    let waiting: Vec<_> = SafetySystem::new()
        .pending_requests()
        .into_iter()
        .filter(|request| !request.is_expired_at(now))
        .collect();
    println!("{}", permissions_report(&waiting));
    Ok(())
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
        "Answer in the client that shows the request, or with `horon debug ambient:approve:<id>` / `horon debug ambient:deny:<id>` when the server runs with `debug_socket = true`.".to_string(),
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
}
