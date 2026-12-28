use super::*;
use crate::tool::Registry;
use std::collections::HashSet;

struct JsonTool;

#[async_trait::async_trait]
impl Tool for JsonTool {
    fn name(&self) -> &str {
        "lookup"
    }

    fn description(&self) -> &str {
        "Return structured data for an id\nMore detail."
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {"id": {"type": "number"}}})
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let id = input["id"].as_i64().unwrap_or_default();
        Ok(ToolOutput::new(json!({ "id": id, "square": id * id }).to_string()))
    }
}

struct TextTool;

#[async_trait::async_trait]
impl Tool for TextTool {
    fn name(&self) -> &str {
        "shout"
    }

    fn description(&self) -> &str {
        "Uppercase text"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new(
            input["text"].as_str().unwrap_or_default().to_uppercase(),
        ))
    }
}

fn ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "codemode-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    }
}

async fn registry() -> Registry {
    let registry = Registry::empty();
    let mut tools = registry.tools.write().await;
    tools.insert("lookup".to_string(), Arc::new(JsonTool));
    tools.insert("shout".to_string(), Arc::new(TextTool));
    tools.insert(
        "codemode".to_string(),
        Arc::new(CodemodeTool::new(registry.downgrade())),
    );
    drop(tools);
    registry
}

#[tokio::test(flavor = "multi_thread")]
async fn session_policy_applies_inside_scripts() {
    let session = "codemode-policy-test";
    crate::tool::set_session_tool_policy(session, None, HashSet::from(["shout".to_string()]));
    let registry = registry().await;
    let out = registry
        .execute(
            "codemode",
            json!({ "code": "return [listTools().map((t) => t.name), 'shout' in tools];" }),
            ctx(session),
        )
        .await;
    crate::tool::clear_session_tool_policy(session);
    let out = out.expect("codemode runs");
    assert!(!out.output.contains("\"shout\""), "{}", out.output);
    assert!(out.output.contains("false"), "{}", out.output);
}

#[tokio::test(flavor = "multi_thread")]
async fn codemode_rejects_unknown_fields_and_avoids_duplicate_error_prefix() {
    let registry = registry().await;

    let unknown = registry
        .execute(
            "codemode",
            json!({ "code": "return 1;", "timeout_ms": 500 }),
            ctx("codemode-unknown-field"),
        )
        .await
        .expect_err("unknown field timeout_ms must be rejected");
    assert!(
        format!("{unknown:#}").contains("unknown field"),
        "unexpected error: {unknown:#}"
    );

    let ok = registry
        .execute(
            "codemode",
            json!({ "code": "return 2 + 2;", "intent": "add", "accept_large_output": false }),
            ctx("codemode-envelope-fields"),
        )
        .await
        .expect("envelope fields intent and accept_large_output are allowed");
    assert!(ok.output.contains('4'), "{}", ok.output);

    let syntax = registry
        .execute(
            "codemode",
            json!({ "code": "function bad( {" }),
            ctx("codemode-syntax-err"),
        )
        .await
        .expect_err("syntax error with 0 calls should fail");
    let msg = format!("{syntax:#}");
    assert!(
        !msg.starts_with("error:") && !msg.starts_with("Error:"),
        "redundant error prefix: {msg}"
    );
}

/// A script may drop what it reads, so its read must not be remembered as text
/// the model has: the next `read` would answer "still in your context".
#[tokio::test(flavor = "multi_thread")]
async fn a_read_inside_a_script_is_not_remembered_as_shown() {
    let registry = registry().await;
    registry
        .register("read".to_string(), Arc::new(crate::tool::read::ReadTool::new()))
        .await;
    let root = tempfile::tempdir().expect("temp dir");
    let file = root.path().join("notes.txt");
    std::fs::write(&file, "one\ntwo\n").expect("seed");
    let code = format!(
        "await tools.read({{file_path: {}, offset: 0, limit: 2}}); return 'ran';",
        json!(file.to_str().expect("utf-8 path"))
    );
    let session = "codemode-read-not-shown";
    let ran = registry
        .execute("codemode", json!({ "code": code }), ctx(session))
        .await
        .expect("the script runs");
    assert!(ran.output.contains("ran"), "{}", ran.output);
    let key = crate::tool::read_state::key_for(&file);
    assert!(crate::tool::read_state::lookup(session, &key).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn codemode_handles_korean_io_non_json_args_timeout_and_graceful_cancel() {
    let registry = registry().await;
    let session = "codemode-korean-cancel";

    // Korean arguments, tool results, console logs, and return value round-trip intact.
    let korean = registry
        .execute(
            "codemode",
            json!({
                "code": r#"
                    console.log("로그: 한글 출력 테스트");
                    const res = await tools.shout({ text: "안녕 horon" });
                    return { 인사: res, 상태: "완료" };
                "#
            }),
            ctx(session),
        )
        .await
        .expect("korean codemode succeeds");
    assert!(korean.output.contains("로그: 한글 출력 테스트"), "{}", korean.output);
    assert!(korean.output.contains("안녕 HORON"), "{}", korean.output);
    assert!(korean.output.contains("\"상태\": \"완료\""), "{}", korean.output);

    // Non-JSON-serializable arguments and store values surface clear JS errors rather than
    // an internal FromJs undefined conversion failure.
    let bad_arg = registry
        .execute(
            "codemode",
            json!({ "code": "return await tools.shout(() => {});" }),
            ctx(session),
        )
        .await
        .expect_err("function argument must fail with clear message");
    let bad_arg_msg = format!("{bad_arg:#}");
    assert!(
        bad_arg_msg.contains("tool arguments must be a JSON object"),
        "unexpected non-JSON arg error: {bad_arg_msg}"
    );

    let bad_store = registry
        .execute(
            "codemode",
            json!({ "code": "store('키', () => {});" }),
            ctx(session),
        )
        .await
        .expect_err("function store value must fail with clear message");
    let bad_store_msg = format!("{bad_store:#}");
    assert!(
        bad_store_msg.contains("not JSON-serializable"),
        "unexpected non-JSON store error: {bad_store_msg}"
    );

    // Synchronous infinite loop hits the 1s timeout cleanly.
    let timed_out = registry
        .execute(
            "codemode",
            json!({ "code": "while (true) {}", "timeout": 1 }),
            ctx(session),
        )
        .await
        .expect_err("infinite loop must time out");
    assert!(
        format!("{timed_out:#}").contains("timed out after 1s"),
        "{timed_out:#}"
    );

    // Mid-execution cancellation via graceful_shutdown_signal stops the script
    // and reports Interrupted instead of waiting for the full timeout.
    let signal = crate::agent::InterruptSignal::new();
    let mut cancel_ctx = ctx(session);
    cancel_ctx.graceful_shutdown_signal = Some(signal.clone());
    let trigger = signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        trigger.fire();
    });
    let cancelled = tokio::time::timeout(
        Duration::from_secs(5),
        registry.execute(
            "codemode",
            json!({ "code": "while (true) {}", "timeout": 30 }),
            cancel_ctx,
        ),
    )
    .await
    .expect("graceful cancel stops codemode promptly")
    .expect("cancelled codemode returns interrupted output");
    assert_eq!(cancelled.verdict, Some(ToolVerdict::Interrupted));
    assert!(cancelled.output.contains("cancelled"), "{}", cancelled.output);
}
