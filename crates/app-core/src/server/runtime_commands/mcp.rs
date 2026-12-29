use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::mcp::{McpClient, McpConfig, McpServerConfig};
use crate::tool::{McpConnection, Registry};

pub(in crate::server) async fn inspect(
    working_dir: Option<&Path>,
    registry: &Registry,
    arguments: &[String],
) -> Result<(Value, String)> {
    // Use the daemon's normal workspace-trust path for each request. A server
    // removed or denied since the list was shown must not be started by a probe.
    let config = McpConfig::load_for_dir(working_dir);
    match arguments {
        [] => Ok(list(
            config,
            |server| registry.mcp_connection(server),
            crate::unusable_files::for_session(crate::unusable_files::Kind::Mcp, working_dir),
        )),
        [verb, name] if verb == "probe" => {
            let Some(server) = config.servers.get(name) else {
                bail!(
                    "Server is not in the trusted MCP configuration. Use /mcp to see available servers and check workspace trust."
                );
            };
            if !server.is_enabled() {
                bail!("This MCP server is disabled. Enable it in the trusted configuration before probing it.");
            }
            probe(name, server, working_dir).await
        }
        _ => bail!("Usage: /mcp or /mcp probe <server>"),
    }
}

/// `connection` is where a server stands in the session that asks. Why one
/// failed stays out, as it may name a private address; a probe has a safe word.
fn list(
    config: McpConfig,
    connection: impl Fn(&str) -> Option<McpConnection>,
    unusable: Vec<Value>,
) -> (Value, String) {
    let mut servers: Vec<_> = config.servers.into_iter().collect();
    servers.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    let mut message = String::from("Trusted MCP servers");
    if servers.is_empty() {
        message.push_str("\nNo servers in the trusted configuration.");
    }
    let rows: Vec<_> = servers
        .into_iter()
        .map(|(name, server)| {
            let enabled = server.is_enabled();
            let connection = match connection(&name).filter(|_| enabled) {
                Some(McpConnection::Connected) => Some("connected"),
                Some(McpConnection::Connecting) => Some("connecting"),
                Some(McpConnection::Failed(_)) => Some("failed"),
                None => None,
            };
            let name = display_name(&name);
            let transport = transport_label(&server);
            let status = match connection {
                Some("failed") => format!("not connected; /mcp probe {name} says why"),
                Some(state) => state.to_string(),
                None if enabled => "enabled".to_string(),
                None => "disabled".to_string(),
            };
            message.push('\n');
            message.push_str(&name);
            message.push_str(" · ");
            message.push_str(transport);
            message.push_str(" · ");
            message.push_str(&status);
            json!({"name": name, "transport": transport, "enabled": enabled, "connection": connection})
        })
        .collect();
    for file in &unusable {
        message.push_str(&format!(
            "\nNot used: {}: {}",
            file["path"].as_str().unwrap_or(""),
            file["reason"].as_str().unwrap_or("")
        ));
    }
    (json!({"servers": rows, "unusable": unusable}), message)
}

async fn probe(name: &str, server: &McpServerConfig, working_dir: Option<&Path>) -> Result<(Value, String)> {
    let transport = transport_label(server);
    let result = McpClient::connect_in_dir(name.to_owned(), server, working_dir).await;
    let mut client = match result {
        Ok(client) => client,
        Err(error) => {
            // A hosting refusal already names the policy and the operation, so
            // the generic transport guidance would hide the real answer.
            if let Some(refusal) = crate::mcp::hosted::find(&error) {
                bail!("{refusal}");
            }
            // Connection errors can carry URLs or subprocess arguments. Keep
            // them off the client-facing surface, and name the local remedy.
            let guidance = if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
            {
                if server.is_stdio() && server.command.trim().contains(char::is_whitespace) {
                    "Check that the configured executable exists. If `command` includes arguments, put them in `args`."
                } else {
                    "Check that the configured executable exists."
                }
            } else if server.is_stdio() {
                "Check that its executable is installed and its working directory is readable."
            } else {
                "Check its URL, credentials and reachability in the MCP configuration."
            };
            bail!("MCP connection over {transport} failed. {guidance}");
        }
    };
    let capabilities = client.handle().server_capabilities();
    let count = client.tools().len();
    client.shutdown().await;
    let name = display_name(name);
    let tools = capabilities.tools.is_some();
    let resources = capabilities.resources.is_some();
    let prompts = capabilities.prompts.is_some();
    let message = format!(
        "MCP probe connected: {name}\nTransport: {transport}\nTools: {tools} ({count} available)\nResources: {resources}\nPrompts: {prompts}"
    );
    let data = json!({
        "server": name,
        "transport": transport,
        "capabilities": {"tools": tools, "resources": resources, "prompts": prompts},
        "tool_count": count,
    });
    Ok((data, message))
}

fn transport_label(server: &McpServerConfig) -> &'static str {
    if server.is_stdio() {
        "stdio"
    } else {
        server
            .remote_transport()
            .map_or("unknown", |transport| transport.label())
    }
}

fn display_name(name: &str) -> String {
    let stripped = crate::message::strip_ansi_escape_sequences(name);
    stripped.chars().filter(|ch| !ch.is_control()).take(100).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_says_where_each_server_stands_and_not_why_one_failed() {
        let config: McpConfig = serde_json::from_value(json!({"mcpServers": {
            "booting": {"command": "x"}, "down": {"command": "x"}, "off": {"command": "x", "disabled": true},
            "up": {"command": "x"}, "waiting": {"command": "x"},
        }}))
        .unwrap();
        let connection = |server: &str| match server {
            "booting" => Some(McpConnection::Connecting),
            "down" => Some(McpConnection::Failed("https://private.example refused".to_string())),
            "waiting" => None,
            _ => Some(McpConnection::Connected),
        };
        let (data, message) = list(config, connection, Vec::new());
        let states: Vec<_> = data["servers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["connection"])
            .collect();
        assert_eq!(
            states,
            [
                &json!("connecting"),
                &json!("failed"),
                &Value::Null,
                &json!("connected"),
                &Value::Null
            ]
        );
        assert!(
            message.contains("booting · stdio · connecting\ndown · stdio · not connected; /mcp probe down says why"),
            "{message}"
        );
        assert!(message.contains("off · stdio · disabled\nup · stdio · connected\nwaiting · stdio · enabled"));
        assert!(!format!("{data}{message}").contains("private.example"));
    }

    #[tokio::test]
    async fn list_keeps_failed_state_from_registry_when_cached_proxies_and_peer_refresh_exist() {
        let registry = Registry::empty();
        let manager = std::sync::Arc::new(tokio::sync::RwLock::new(crate::mcp::McpManager::new()));
        let tool_def = crate::mcp::McpToolDef {
            name: "search".to_string(),
            description: None,
            input_schema: json!({"type": "object"}),
        };
        let cached = crate::mcp::create_mcp_tools_from_cached_many(
            &[("down".to_string(), tool_def.clone())],
            std::sync::Arc::clone(&manager),
        );
        registry.reconcile_mcp_tools(cached).await;
        registry.record_mcp_connection("down", McpConnection::Failed("spawn failed".to_string()));
        let peer = crate::mcp::create_mcp_tools_from_cached_many(&[("up".to_string(), tool_def)], manager);
        registry.refresh_mcp_tools(peer, &[String::from("up")]).await;
        registry.record_mcp_connection("up", McpConnection::Connected);

        let config: McpConfig = serde_json::from_value(json!({"mcpServers": {
            "down": {"command": "x"}, "up": {"command": "x"},
        }}))
        .unwrap();
        let (data, message) = list(config, |server| registry.mcp_connection(server), Vec::new());
        let states: Vec<_> = data["servers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["connection"])
            .collect();
        assert_eq!(states, [&json!("failed"), &json!("connected")]);
        assert!(
            message.contains("down · stdio · not connected; /mcp probe down says why\nup · stdio · connected"),
            "{message}"
        );
    }
}
