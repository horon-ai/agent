use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
struct EchoHost {
    calls: AtomicUsize,
}

impl Host for EchoHost {
    fn call_tool(&self, name: String, args: Value) -> BoxFuture<'static, Result<Value, String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            match name.as_str() {
                "echo" => Ok(json!({ "echo": args })),
                "fail" => Err("boom".to_string()),
                "slow" => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok(json!("slow-done"))
                }
                "hang" => {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    Ok(Value::Null)
                }
                _ => Err(format!("unexpected {name}")),
            }
        })
    }
}

fn tools() -> Vec<ToolInfo> {
    ["echo", "fail", "slow", "hang"]
        .into_iter()
        .map(|name| ToolInfo {
            name: name.into(),
            description: format!("{name} tool\nsecond line"),
            input_schema: json!({ "type": "object" }),
        })
        .collect()
}

async fn exec(code: &str) -> RunOutput {
    exec_with(code, Map::new(), Limits::default()).await
}

async fn exec_with(code: &str, store: Map<String, Value>, limits: Limits) -> RunOutput {
    let host = Arc::new(EchoHost {
        calls: AtomicUsize::new(0),
    });
    run(code.to_string(), host, tools(), store, limits).await
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_tools_via_proxy_and_call_tool() {
    let out = exec(
        r#"
        const a = await tools.echo({ x: 1 });
        const b = await callTool("echo", { y: 2 });
        return [a, b];
        "#,
    )
    .await;
    assert_eq!(out.error, None);
    assert_eq!(
        out.result,
        Some(json!([{ "echo": { "x": 1 } }, { "echo": { "y": 2 } }]))
    );
    assert_eq!(out.tool_calls, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_host_apis_are_exposed() {
    let out = exec(
        r#"
        return [typeof require, typeof process, typeof fetch, typeof setTimeout, typeof std, typeof os];
        "#,
    )
    .await;
    assert_eq!(
        out.result,
        Some(json!([
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined"
        ]))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_never_ends_is_reported_as_timed_out() {
    for code in ["while (true) {}", "await null; while (true) {}"] {
        let limits = Limits {
            timeout: Duration::from_secs(1),
            ..Limits::default()
        };
        let out = exec_with(code, Map::new(), limits).await;
        assert_eq!(out.error.as_deref(), Some("timed out after 1s"), "{code}");
    }
}
