//! Explicit MCP OAuth management. Listing never connects or refreshes tokens.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::args::McpCommand;
use crate::mcp::{McpConfig, McpServerConfig, oauth};

fn remote_server<'a>(config: &'a McpConfig, name: &str) -> Result<(&'a McpServerConfig, &'a str)> {
    let server = config.servers.get(name).with_context(|| {
        format!("MCP server '{name}' is not configured. Run `horon-agent mcp list` to see configured names.")
    })?;
    if !server.is_remote() {
        bail!("MCP server '{name}' uses stdio. OAuth login/logout is only supported for remote HTTP/SSE servers.");
    }
    let url = server
        .url
        .as_deref()
        .filter(|url| !url.trim().is_empty())
        .with_context(|| format!("Remote MCP server '{name}' has no URL configured."))?;
    Ok((server, url))
}

fn static_auth(server: &McpServerConfig) -> bool {
    server
        .headers
        .keys()
        .any(|key| key.eq_ignore_ascii_case("authorization"))
}

fn auth_status(server: &McpServerConfig, stored: Option<&oauth::OAuthStatus>) -> &'static str {
    if !server.is_remote() {
        return "not applicable";
    }
    if static_auth(server) {
        return "static Authorization header";
    }
    if stored.is_some_and(|entry| entry.logged_in) {
        "OAuth credentials stored"
    } else {
        "no OAuth credentials stored"
    }
}

fn policy_permits_row(policy: &crate::hosting::HostingPolicy, name: &str, server: &McpServerConfig) -> bool {
    if !policy.is_hosted() {
        return true;
    }
    if policy.is_shared_worker() {
        return false;
    }
    policy.permits_mcp_server(name) && (server.is_remote() || policy.allows_shared_children())
}

fn server_rows(config: &McpConfig, policy: Option<&crate::hosting::HostingPolicy>) -> Result<Vec<Value>> {
    let mut names: Vec<_> = config
        .servers
        .iter()
        .filter(|(name, server)| policy.is_none_or(|policy| policy_permits_row(policy, name, server)))
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let server = &config.servers[name];
            let stored = if server.is_remote() && !static_auth(server) {
                server.url.as_deref().map(oauth::status).transpose()?
            } else {
                None
            };
            Ok(json!({
                "name": name,
                "transport": server.remote_transport().map_or("stdio", |kind| kind.label()),
                "enabled": server.is_enabled(),
                "auth": auth_status(server, stored.as_ref()),
            }))
        })
        .collect()
}

fn render_list(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "No MCP servers configured. Add servers to ~/.horon/mcp.json or .horon/mcp.json.\n".into();
    }
    let mut output = String::from("Configured MCP servers (not a connection check):\n");
    for row in rows {
        output.push_str(&format!(
            "  {} [{}; {}] {}\n",
            row["name"].as_str().unwrap_or("<unnamed>"),
            row["transport"].as_str().unwrap_or("unknown"),
            if row["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            },
            row["auth"].as_str().unwrap_or("unknown")
        ));
    }
    output
}

pub(crate) async fn run(action: McpCommand) -> Result<()> {
    crate::server::hosted_tenant::enforce_at_startup()?;
    let policy = crate::hosting::current()?;
    crate::workspace_trust::set_explicit_cli(true);
    let config = McpConfig::load();
    for (path, why) in crate::mcp::unreadable_configs() {
        eprintln!("warning: {} is not used: {why}", path.display());
    }
    match action {
        McpCommand::Test { server: name } => {
            let server = config.servers.get(&name).with_context(|| {
                format!("MCP server '{name}' is not configured. Run `horon-agent mcp list` to see configured names.")
            })?;
            let operation = if server.is_remote() {
                crate::mcp::hosted::HostedOperation::Remote
            } else {
                crate::mcp::hosted::HostedOperation::Stdio
            };
            crate::mcp::hosted::check(policy, &crate::mcp::hosted::HostedRequest::server(operation, &name))?;
            let mut client = crate::mcp::McpClient::connect(name.clone(), server)
                .await
                .with_context(|| {
                    // Signing in cannot help a local program that does not start.
                    let login = if server.is_remote() {
                        format!(" If it asks for authorization, run `horon-agent mcp login {name}` first.")
                    } else {
                        String::new()
                    };
                    format!("Failed to connect to MCP server '{name}'.{login}")
                })?;
            let info = client.server_info();
            let mut tools = client.tools();
            tools.sort_by(|left, right| left.name.cmp(&right.name));
            client.shutdown().await;
            println!("Connected to MCP server '{name}' and disconnected cleanly.");
            if let Some(info) = info {
                println!(
                    "Server: {} {}",
                    info.name,
                    info.version.as_deref().unwrap_or("(version not reported)")
                );
            }
            println!("Tools: {}", tools.len());
            for tool in tools {
                println!("  {}", tool.name);
            }
        }
        McpCommand::List { json } => {
            if policy.is_shared_worker() {
                crate::mcp::hosted::check(
                    policy,
                    &crate::mcp::hosted::HostedRequest {
                        operation: crate::mcp::hosted::HostedOperation::Remote,
                        server: None,
                        package: None,
                    },
                )?;
            }
            let rows = server_rows(&config, Some(policy))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                print!("{}", render_list(&rows));
            }
        }
        McpCommand::Login {
            server: name,
            no_browser,
        } => {
            let (server, url) = remote_server(&config, &name)?;
            if static_auth(server) {
                bail!(
                    "MCP server '{name}' has a static Authorization header, which takes precedence over OAuth. Remove that header from MCP config before using `horon-agent mcp login {name}`."
                );
            }
            let mode = if no_browser {
                oauth::BrowserPreference::Print
            } else {
                oauth::BrowserPreference::Open
            };
            eprintln!("Discovering OAuth configuration for MCP server '{name}'...");
            oauth::login(url, mode, |url| {
                eprintln!("Open this URL to authorize MCP access:\n{url}\nWaiting for the browser callback (up to five minutes). Keep this command running.");
                if no_browser {
                    eprintln!("The callback must reach this machine's loopback listener. Over SSH, forward the callback port shown in redirect_uri or run login on the browser's machine.");
                }
            }).await.with_context(|| format!("OAuth login failed for MCP server '{name}'"))?;
            println!("Logged in to MCP server '{name}'. Reconnect it or reload MCP servers to use the credentials.");
        }
        McpCommand::Logout { server: name } => {
            let (_, url) = remote_server(&config, &name)?;
            let removed = oauth::logout(url)?;
            println!(
                "{} for MCP server '{name}'.",
                if removed {
                    "Removed local OAuth credentials"
                } else {
                    "No local OAuth credentials stored"
                }
            );
            println!(
                "This does not revoke tokens, remove static headers, or close existing MCP connections. Disconnect/reconnect active servers to stop using the old token."
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> McpConfig {
        serde_json::from_value(json!({"servers": {
            "local": {"command": "test", "args": ["secret-command-arg"]},
            "remote": {"url": "https://example.com/mcp?secret=token", "headers": {"aUtHoRiZaTiOn": "Bearer secret-header"}, "enabled": false},
            "broken": {"type": "http"}
        }})).unwrap()
    }

    #[test]
    fn mcp_cli_list_is_sorted_redacted_and_shows_static_auth_precedence() {
        let rows = server_rows(&config(), None).unwrap();
        assert_eq!(rows[0]["name"], "broken");
        assert_eq!(rows[2]["auth"], "static Authorization header");
        let output = render_list(&rows);
        assert!(output.contains("remote [http; disabled]"));
        assert!(!serde_json::to_string(&rows).unwrap().contains("secret"));
        assert!(!output.contains("secret"));
        assert!(render_list(&[]).contains("No MCP servers configured"));
    }
}
