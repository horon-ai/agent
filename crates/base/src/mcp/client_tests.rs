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
    let manager = manager(server(&calls, json!([]), "echo 'no such account' >&2; exit 1"));

    let error = manager
        .call_tool("t", "pay", json!({}))
        .await
        .expect_err("the server died");
    let said = "exited before it answered; it last wrote: no such account";
    assert!(format!("{error:#}").contains(said), "{error:#}");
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

/// A slow or hung MCP tool call must not hold the `McpManager` read lock across
/// the RPC wait, or concurrent `reload`/write operations stall behind it.
#[test]
fn mcp_tool_execute_releases_manager_read_lock_during_slow_call() {
    use horon_agent_tool_core::ToolContext;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::RwLock;

    struct HomeGuard(Option<std::ffi::OsString>);
    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(prev) => unsafe { std::env::set_var("HORON_HOME", prev) },
                None => unsafe { std::env::remove_var("HORON_HOME") },
            }
        }
    }

    let _env_lock = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("create temp HORON_HOME");
    let _home_guard = HomeGuard(std::env::var_os("HORON_HOME"));
    unsafe { std::env::set_var("HORON_HOME", &home) };

    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    runtime.block_on(async {
        let calls = dir.path().join("calls");
        let tool_defs = json!([{ "name": "slow", "inputSchema": { "type": "object" } }]);
        let config = server(&calls, tool_defs.clone(), "sleep 30");
        let mgr = Arc::new(RwLock::new(manager(config.clone())));
        mgr.read()
            .await
            .connect("t", &config)
            .await
            .expect("connect slow server");

        let tools = crate::mcp::create_mcp_tools(Arc::clone(&mgr)).await;
        let (_, tool) = tools
            .into_iter()
            .find(|(_, t)| t.name() == "slow")
            .expect("slow MCP tool proxy");

        let ctx = ToolContext {
            session_id: "s".to_string(),
            message_id: "m".to_string(),
            tool_call_id: "c".to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: horon_agent_tool_core::ToolExecutionMode::Direct,
        };
        let in_flight = tokio::spawn(async move { tool.execute(json!({}), ctx).await });

        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while !calls.exists() || std::fs::read_to_string(&calls).unwrap_or_default().is_empty() {
            assert!(
                Instant::now() < wait_deadline,
                "slow MCP tool call never reached server"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let reloaded = tokio::time::timeout(Duration::from_secs(3), async {
            let mut writer = mgr.write().await;
            writer.reload().await
        })
        .await
        .expect("manager write/reload must not stall behind an in-flight slow MCP tool call")
        .expect("reload succeeds against empty temp HORON_HOME");
        assert_eq!(reloaded.0, 0);

        let call_outcome = tokio::time::timeout(Duration::from_secs(3), in_flight)
            .await
            .expect("disconnected slow call should unwind promptly")
            .expect("tool task should not panic");
        assert!(
            call_outcome.is_err(),
            "reloading away the server should fail the interrupted tool call cleanly"
        );

        // SharedMcpPool::call_tool must also drop its `handles` read lock
        // before awaiting the RPC so `disconnect_all` / `reload` does not stall.
        let pool_calls = dir.path().join("pool_calls");
        let pool_config = server(&pool_calls, tool_defs, "sleep 30");
        let pool = Arc::new(crate::mcp::SharedMcpPool::new(crate::mcp::McpConfig::default()));
        pool.connect_server("t", &pool_config)
            .await
            .expect("connect slow pool server");

        let pool_for_call = Arc::clone(&pool);
        let pool_in_flight = tokio::spawn(async move { pool_for_call.call_tool("t", "slow", json!({})).await });
        let pool_deadline = Instant::now() + Duration::from_secs(5);
        while !pool_calls.exists() || std::fs::read_to_string(&pool_calls).unwrap_or_default().is_empty() {
            assert!(
                Instant::now() < pool_deadline,
                "slow pooled MCP tool call never reached server"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        tokio::time::timeout(Duration::from_secs(3), pool.disconnect_all())
            .await
            .expect("pool disconnect_all must not stall behind an in-flight SharedMcpPool::call_tool");
        let pool_outcome = tokio::time::timeout(Duration::from_secs(3), pool_in_flight)
            .await
            .expect("disconnected pooled slow call should unwind promptly")
            .expect("pooled tool task should not panic");
        assert!(
            pool_outcome.is_err(),
            "disconnecting the pool should fail the interrupted tool call cleanly"
        );
    });
}

#[test]
fn an_answer_whose_number_came_back_as_text_finds_its_request() {
    let id = |id: &str| {
        let line = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#);
        serde_json::from_str::<crate::mcp::JsonRpcResponse>(&line).unwrap().id
    };
    assert_eq!(
        ["7", "\"7\"", "7.0", "null", "-1", "7.5"].map(id),
        [Some(7), Some(7), Some(7), None, None, None]
    );
}

#[tokio::test]
async fn closed_handle_keeps_redacted_last_words_and_near_deadline_crash_is_not_timeout() {
    let dir = tempfile::tempdir().expect("temp dir");
    let calls = dir.path().join("calls");
    let secret = format!("ghp_{}", "a1B2c3".repeat(6));
    let on_call = format!("echo 'auth failed for {secret}' >&2; exit 1");
    let config = server(
        &calls,
        json!([{"name": "pay", "inputSchema": {"type": "object"}}]),
        &on_call,
    );
    let client = super::McpClient::connect("t".to_string(), &config)
        .await
        .expect("connect");
    let handle = client.handle();

    let first_err = format!("{:#}", handle.call_tool("pay", json!({})).await.unwrap_err());
    assert!(
        first_err.contains("exited before it answered; it last wrote:"),
        "{first_err}"
    );
    assert!(first_err.contains("[REDACTED_SECRET]"), "{first_err}");
    assert!(!first_err.contains(&secret), "raw secret leaked: {first_err}");

    // A second call on the already-closed handle still quotes redacted last words.
    let second_err = format!("{:#}", handle.call_tool("pay", json!({})).await.unwrap_err());
    assert!(second_err.contains("connection closed"), "{second_err}");
    assert!(second_err.contains("it last wrote:"), "{second_err}");
    assert!(second_err.contains("[REDACTED_SECRET]"), "{second_err}");
    assert!(!second_err.contains(&secret), "raw secret leaked: {second_err}");

    // A crash near `request_timeout` with a grandchild holding stderr open must not
    // be misreported as a timeout when the 500ms stderr drain runs outside the deadline.
    let calls_near = dir.path().join("calls_near");
    let mut near_cfg = server(
        &calls_near,
        json!([{"name": "slow_crash", "inputSchema": {"type": "object"}}]),
        "sleep 0.7; echo 'fatal crash near deadline' >&2; (sleep 0.8 >/dev/null) & exit 1",
    );
    near_cfg.timeout_secs = Some(1);
    let near_client = super::McpClient::connect("t".to_string(), &near_cfg)
        .await
        .expect("connect near");
    let near_err = format!(
        "{:#}",
        near_client
            .handle()
            .call_tool("slow_crash", json!({}))
            .await
            .unwrap_err()
    );
    assert!(
        near_err.contains("exited before it answered; it last wrote: fatal crash near deadline"),
        "expected crash reason instead of timeout: {near_err}"
    );
    assert!(!near_err.contains("Request timeout"), "{near_err}");
}

#[tokio::test]
async fn direct_stdio_shutdown_kills_grandchild_and_reaps() {
    let dir = tempfile::tempdir().expect("temp dir");

    // 1. Explicit shutdown() terminates the isolated MCP process group (grandchild included) and reaps.
    let pids_shutdown = dir.path().join("shutdown.pids");
    let script = |pids_path: &Path| {
        format!(
            r#"sleep 30 &
gc=$!
printf '%s,%s\n' "$$" "$gc" > '{}'
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"t"}}}}}}\n' "$id" ;;
    *'"tools/list"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[]}}}}\n' "$id" ;;
  esac
done"#,
            pids_path.display()
        )
    };
    let read_pair = |path: &Path| -> (u32, u32) {
        for _ in 0..100 {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Some((a, b)) = text.trim().split_once(',')
                && let (Ok(p1), Ok(p2)) = (a.parse::<u32>(), b.parse::<u32>())
            {
                return (p1, p2);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("pids not written to {}", path.display());
    };

    let cfg1 = shell(&script(&pids_shutdown));
    let mut client1 = super::McpClient::connect("t1".to_string(), &cfg1)
        .await
        .expect("connect client1");
    let (sh1, gc1) = read_pair(&pids_shutdown);
    client1.shutdown().await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let gc1_alive = horon_agent_platform::is_process_running(gc1);
    if gc1_alive {
        horon_agent_platform::terminate_process(gc1, std::time::Duration::from_millis(50));
    }
    assert!(!gc1_alive, "MCP grandchild {gc1} survived client.shutdown()");
    assert_eq!(
        horon_agent_platform::try_reap_child_process(sh1).expect("reap check"),
        None,
        "MCP child {sh1} remained an unreaped zombie after shutdown()"
    );

    // 2. Dropping McpClient without calling shutdown() also kills the grandchild and reaps.
    let pids_drop = dir.path().join("drop.pids");
    let cfg2 = shell(&script(&pids_drop));
    let client2 = super::McpClient::connect("t2".to_string(), &cfg2)
        .await
        .expect("connect client2");
    let (sh2, gc2) = read_pair(&pids_drop);
    drop(client2);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if !horon_agent_platform::is_process_running(gc2) && !horon_agent_platform::is_process_running(sh2) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let gc2_alive = horon_agent_platform::is_process_running(gc2);
    if gc2_alive {
        horon_agent_platform::terminate_process(gc2, std::time::Duration::from_millis(50));
    }
    assert!(!gc2_alive, "MCP grandchild {gc2} survived McpClient::drop");
    assert_eq!(
        horon_agent_platform::try_reap_child_process(sh2).expect("reap check"),
        None,
        "MCP child {sh2} remained an unreaped zombie after drop"
    );
}
