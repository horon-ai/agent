//! Client and manager tests whose fixture is a POSIX shell MCP server.

use super::is_sensitive_inherited_env_key;
use crate::mcp::{McpConfig, McpManager, McpServerConfig, ToolCallResult, tool_output};
use serde_json::json;
use std::path::Path;

/// A server that answers `initialize` and `tools/list` with `tools`, logs each
/// call to `calls` and then does `on_call`.
fn server(calls: &Path, tools: serde_json::Value, on_call: &str) -> McpServerConfig {
    let reply =
        |result: serde_json::Value| format!(r#"printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" '{result}'"#);
    let script = format!(
        r#"while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) {} ;;
    *'"tools/list"'*) {} ;;
    *'"tools/call"'*) echo call >> '{}'; {on_call} ;;
  esac
done"#,
        reply(json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "t"}})),
        reply(json!({ "tools": tools })),
        calls.display(),
    );
    shell(&script)
}

fn shell(script: &str) -> McpServerConfig {
    serde_json::from_value(json!({"command": "sh", "args": ["-c", script], "shared": false})).expect("a server config")
}

fn manager(server: McpServerConfig) -> McpManager {
    McpManager::with_config(McpConfig {
        servers: [("t".to_string(), server)].into(),
    })
}

/// The first call of a session may be the one that connects the server, so its
/// failure looks like a connection that was never there.
#[tokio::test]
async fn a_call_the_server_received_is_not_sent_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let calls = dir.path().join("calls");
    let manager = manager(server(&calls, json!([]), "exit 1"));

    let error = manager
        .call_tool("t", "pay", json!({}))
        .await
        .expect_err("the server died");
    assert!(format!("{error:#}").contains("exited before it answered"), "{error:#}");
    assert_eq!(std::fs::read_to_string(&calls).expect("the call log"), "call\n");
}

#[tokio::test]
async fn one_malformed_tool_does_not_hide_the_others() {
    let dir = tempfile::tempdir().expect("temp dir");
    let schema = json!({"type": "object"});
    let tools = json!([
        1, {"inputSchema": schema}, {"name": "", "inputSchema": schema},
        {"name": "plain"}, {"name": "twice", "inputSchema": schema}, {"name": "twice", "inputSchema": schema},
    ]);
    let config = server(&dir.path().join("calls"), tools, "exit 1");
    let manager = manager(config.clone());

    manager.connect("t", &config).await.expect("the server connects");
    let tools = manager.all_tools().await;
    let names: Vec<_> = tools.iter().map(|(_, tool)| tool.name.as_str()).collect();
    assert_eq!(names, ["plain", "twice"]);
    assert_eq!(tools[0].1.input_schema, json!({"type": "object", "properties": {}}));
}

#[tokio::test]
async fn a_server_that_cannot_start_is_quoted() {
    let config = shell("echo 'cannot open the database' >&2; exit 3");
    let manager = manager(config.clone());
    let error = manager.connect("t", &config).await.expect_err("the server exits");
    assert!(
        format!("{error:#}").contains("it last wrote: cannot open the database"),
        "{error:#}"
    );
}

#[test]
fn a_malformed_block_does_not_hide_the_result() {
    let texts = |content: serde_json::Value| {
        let result: ToolCallResult = serde_json::from_value(json!({ "content": content })).expect("a result");
        tool_output(result, "t".to_string(), false).output
    };
    assert_eq!(texts(json!("done")), "done");
    assert_eq!(texts(json!(null)), "");
    assert!(texts(json!([null, {"type": "image"}, {"type": "text", "text": "done"}])).ends_with("\ndone"));
}

#[test]
fn inherited_mcp_env_scrubs_provider_credentials() {
    for key in [
        "ANTHROPIC_API_KEY",
        "openai_api_key",
        "CURSOR_ACCESS_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "GOOGLE_APPLICATION_CREDENTIALS",
    ] {
        assert!(is_sensitive_inherited_env_key(key), "must scrub {key}");
    }
    for key in ["PATH", "HOME", "RUST_LOG", "HORON_AGENT_OPENROUTER_API_KEY_NAME"] {
        assert!(!is_sensitive_inherited_env_key(key), "must preserve {key}");
    }
}

#[tokio::test]
async fn stdio_survives_non_utf8_noise_and_strips_ansi_from_mcp_surfaces() {
    let script = r#"
printf '\033[31mBOOT_STDERR\033[0m\033]0;evil\007\n' >&2
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*)
      printf 'NOT_JSON_NOISE\n'
      printf '\377\376\375BAD_UTF8_LINE\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{},"prompts":{}},"serverInfo":{"name":"t"}}}\n' "$id"
      ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"한글_도구","description":"\u001b[31m경고\u001b[0m\u001b]2;title\u0007 설명","inputSchema":{"type":"object"}},{"name":"fail_rpc","description":"err","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *'"resources/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"uri":"mem://doc","name":"문서","description":"\u001b[31m리소스\u001b[0m 설명"}]}}\n' "$id"
      ;;
    *'"resources/read"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"contents":[{"uri":"mem://doc","text":"\u001b[35m본문\u001b[0m 내용"}]}}\n' "$id"
      ;;
    *'"prompts/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"prompts":[{"name":"요약","description":"\u001b[34m프롬프트\u001b[0m 설명"}]}}\n' "$id"
      ;;
    *'"prompts/get"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"description":"\u001b[33m안내\u001b[0m","messages":[{"role":"user","content":{"type":"text","text":"\u001b[36m질문\u001b[0m 본문"}}]}}\n' "$id"
      ;;
    *'"한글_도구"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"\u001b[32m안녕하세요\u001b[0m 결과"}]}}\n' "$id"
      ;;
    *'"fail_rpc"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"\u001b[31m실패\u001b[0m","data":"\u001b[33m상세\u001b[0m"}}\n' "$id"
      ;;
  esac
done"#;
    let config = shell(script);
    let mgr = manager(config.clone());
    mgr.connect("t", &config)
        .await
        .expect("non-UTF-8 stdout noise must not kill the stdio connection");

    let tools = mgr.all_tools().await;
    let desc = tools
        .iter()
        .find(|(_, tool)| tool.name == "한글_도구")
        .and_then(|(_, tool)| tool.description.as_deref())
        .expect("Korean tool description");
    assert_eq!(desc, "경고 설명");

    let ok = mgr
        .call_tool("t", "한글_도구", json!({}))
        .await
        .expect("Korean tool call");
    assert_eq!(tool_output(ok, "t".to_string(), false).output, "안녕하세요 결과");

    let rpc_err = mgr.call_tool("t", "fail_rpc", json!({})).await.expect_err("RPC error");
    assert_eq!(format!("{rpc_err:#}"), "MCP error -32602: 실패 (상세)");

    let handle = mgr.server_handle("t").await.expect("handle");
    let resources = handle.list_resources().await.expect("resources");
    assert_eq!(resources[0].description.as_deref(), Some("리소스 설명"));
    let read = handle.read_resource("mem://doc").await.expect("read resource");
    assert_eq!(super::super::tool::render_resource_body(&read.contents[0]), "본문 내용");
    let prompts = handle.list_prompts().await.expect("prompts");
    assert_eq!(prompts[0].description.as_deref(), Some("프롬프트 설명"));
    let prompt = handle.get_prompt("요약", None).await.expect("get prompt");
    assert_eq!(
        super::super::tool::render_prompt_result(&prompt),
        "안내\nuser: 질문 본문"
    );

    // Startup failure stderr quotes must also have ANSI stripped.
    let bad_cfg = shell(r#"printf '\033[31m치명적 오류\033[0m\033]0;evil\007\n' >&2; exit 2"#);
    let bad_mgr = manager(bad_cfg.clone());
    let start_err = bad_mgr.connect("t", &bad_cfg).await.expect_err("startup exit");
    let rendered = format!("{start_err:#}");
    assert!(rendered.contains("it last wrote: 치명적 오류"), "{rendered}");
    assert!(
        !rendered.contains('\u{1b}'),
        "ANSI leaked into stderr quote: {rendered}"
    );
}
