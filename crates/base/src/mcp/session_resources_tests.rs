//! A stdio MCP server one session owns counts toward that session's resources
//! while its client lives. The fixture is a POSIX shell MCP server.

use super::client::McpClient;
use super::protocol::McpServerConfig;
use crate::session_processes::{self, ToolProcessKind};

fn shell_server() -> McpServerConfig {
    let script = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stub","version":"0"}}}\n' "$id"
      ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id"
      ;;
  esac
done
"#;
    McpServerConfig {
        command: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), script.to_string()],
        env: Default::default(),
        shared: false,
        transport: None,
        url: None,
        headers: std::collections::HashMap::new(),
        enabled: None,
        disabled: None,
        timeout_secs: Some(10),
    }
}

fn session(name: &str) -> String {
    format!("mcp-resources-{name}-{}", std::process::id())
}

#[tokio::test]
async fn an_owned_server_counts_toward_its_session_while_connected() {
    let id = session("owned");
    let mut client = McpClient::connect("notes".to_string(), &shell_server())
        .await
        .expect("connect");
    client.count_toward(&id, "notes");
    let rows = session_processes::snapshot(&id).processes;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].kind, ToolProcessKind::Mcp);
    assert_eq!(rows[0].label, "notes");

    drop(client);
    assert!(session_processes::snapshot(&id).processes.is_empty());
}

#[tokio::test]
async fn a_server_without_a_session_is_not_counted() {
    let mut client = McpClient::connect("pooled".to_string(), &shell_server())
        .await
        .expect("connect");
    client.count_toward("", "pooled");
    assert!(session_processes::snapshot("").processes.is_empty());
}
