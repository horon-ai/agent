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
async fn script_composes_registry_tools() {
    let registry = registry().await;
    let out = registry
        .execute(
            "codemode",
            json!({
                "code": r#"
                    const rows = await Promise.all([1, 2, 3].map((id) => tools.lookup({ id })));
                    const loud = await tools.shout({ text: "done" });
                    console.log("rows", rows.length);
                    return { total: rows.reduce((s, r) => s + r.square, 0), loud };
                "#
            }),
            ctx("codemode-compose-test"),
        )
        .await
        .expect("codemode runs");
    assert!(out.output.contains("\"total\": 14"), "{}", out.output);
    assert!(out.output.contains("\"loud\": \"DONE\""), "{}", out.output);
    assert!(out.output.contains("console:\nrows 3"), "{}", out.output);
    assert!(out.output.contains("[4 tool calls"), "{}", out.output);
}

#[tokio::test(flavor = "multi_thread")]
async fn script_cannot_call_itself_or_batch() {
    let registry = registry().await;
    let out = registry
        .execute(
            "codemode",
            json!({ "code": "return listTools().map((t) => t.name);" }),
            ctx("codemode-exclusion-test"),
        )
        .await
        .expect("codemode runs");
    assert!(out.output.contains("lookup"), "{}", out.output);
    assert!(!out.output.contains("\"codemode\""), "{}", out.output);

    let err = registry
        .execute(
            "codemode",
            json!({ "code": "return await tools.codemode({ code: 'return 1' });" }),
            ctx("codemode-exclusion-test"),
        )
        .await;
    let text = match err {
        Ok(out) => out.output,
        Err(err) => err.to_string(),
    };
    assert!(text.contains("unknown tool 'codemode'"), "{text}");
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
async fn uncaught_errors_without_side_effects_are_tool_errors() {
    let registry = registry().await;
    let err = registry
        .execute(
            "codemode",
            json!({ "code": "throw new Error('broken script')" }),
            ctx("codemode-error-test"),
        )
        .await
        .expect_err("pure failure is a tool error");
    assert!(err.to_string().contains("broken script"), "{err}");
}

/// A command tool whose run exits with `code`, the way `bash` reports one.
struct ExitTool;

#[async_trait::async_trait]
impl Tool for ExitTool {
    fn name(&self) -> &str {
        "exiter"
    }

    fn description(&self) -> &str {
        "Exit with a code"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {"code": {"type": "number"}}})
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let code = input["code"].as_i64().unwrap_or(0);
        Ok(ToolOutput::new(format!("out\n\n\nExit code: {code}"))
            .with_metadata(json!({ "exit_status": { "exit_code": code, "signal": null } })))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_exits_non_zero_throws_inside_a_script() {
    let registry = registry().await;
    registry
        .tools
        .write()
        .await
        .insert("exiter".to_string(), Arc::new(ExitTool));
    let out = registry
        .execute(
            "codemode",
            json!({
                "code": r#"
                    const ok = await tools.exiter({ code: 0 });
                    try {
                        await tools.exiter({ code: 3 });
                        return { ok, failed: "no throw" };
                    } catch (error) {
                        return { ok, failed: String(error.message) };
                    }
                "#
            }),
            ctx("codemode-exit-test"),
        )
        .await
        .expect("codemode runs");
    assert!(out.output.contains("Exit code: 0"), "{}", out.output);
    assert!(!out.output.contains("no throw"), "{}", out.output);
    assert!(out.output.contains("Exit code: 3"), "{}", out.output);
}

#[tokio::test(flavor = "multi_thread")]
async fn script_tool_calls_measure_the_session_budget_not_the_default_one() {
    const SESSION_BUDGET: usize = 20_000;

    struct HugeTool;

    #[async_trait::async_trait]
    impl Tool for HugeTool {
        fn name(&self) -> &str {
            "huge"
        }
        fn description(&self) -> &str {
            "Return an oversized result"
        }
        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
            // Condensed to the 48 KiB generic budget (~8k tokens) before the
            // guard sees it: above the 6k single-output ceiling of a 20k session
            // budget, below the 50k ceiling of the 200k default budget that a
            // plain clone installs.
            Ok(ToolOutput::new("x".repeat(150_000)))
        }
    }

    let registry = Registry::empty();
    {
        let mut tools = registry.tools.write().await;
        tools.insert("huge".to_string(), Arc::new(HugeTool));
        tools.insert(
            "codemode".to_string(),
            Arc::new(CodemodeTool::new(registry.downgrade())),
        );
    }
    *registry.compaction().try_write().expect("fresh lock is uncontended") =
        crate::compaction::CompactionManager::new().with_budget(SESSION_BUDGET);

    let out = registry
        .execute(
            "codemode",
            json!({"code": "const text = await tools.huge({}); return text.slice(0, 120);"}),
            ctx("codemode-budget-test"),
        )
        .await
        .expect("codemode runs");

    let prefix: String = out.output.chars().take(200).collect();
    println!("QA codemode report prefix={prefix}");
    assert!(
        out.output.contains("OUTPUT WITHHELD"),
        "a script's tool call must be refused against the session's budget, got: {prefix}"
    );
    assert!(
        out.output.contains("20k"),
        "the refusal must name the session budget, not the default one, got: {prefix}"
    );
}

#[test]
fn report_renders_strings_raw_and_lists_store_keys() {
    let mut store = Map::new();
    store.insert("k".into(), json!(1));
    let out = horon_agent_codemode::RunOutput {
        result: Some(json!("plain text")),
        tool_calls: 1,
        store,
        ..Default::default()
    };
    let report = render_report(&out);
    assert!(report.starts_with("result:\nplain text\n"), "{report}");
    assert!(report.contains("[1 tool call, "), "{report}");
    assert!(report.contains("stored: k]"), "{report}");
}

#[tokio::test(flavor = "multi_thread")]
async fn uncaught_failure_after_a_call_keeps_diagnostics_and_a_failed_verdict() {
    let registry = registry().await;
    let out = registry.execute(
        "codemode",
        json!({
            "code": "await tools.lookup({id: 1}); console.log('한글'.repeat(19000)); throw Error('keep this error');"
        }),
        ctx("codemode-noisy-failure"),
    ).await.expect("keep diagnostic output after dispatch");
    assert_eq!(out.verdict, Some(ToolVerdict::Failed));
    assert!(out.output.contains("console output truncated"));
    assert!(out.output.contains("keep this error"));
    assert!(out.output.contains("[1 tool call,"));
    assert!(out.output.len() <= MAX_REPORT_BYTES);
}

#[test]
fn utf8_report_keeps_the_result_and_call_summary_after_console_truncation() {
    let out = horon_agent_codemode::RunOutput {
        logs: vec!["한글".repeat(12_000)],
        result: Some(json!({"count": 17})),
        tool_calls: 17,
        ..Default::default()
    };
    let report = render_report(&out);
    assert!(report.contains("console output truncated"));
    assert!(report.contains("\"count\": 17"));
    assert!(report.contains("[17 tool calls,"));
    assert!(report.len() <= MAX_REPORT_BYTES);

    let large = horon_agent_codemode::RunOutput {
        result: Some(Value::String("한글".repeat(20_000))),
        tool_calls: 2,
        ..Default::default()
    };
    let report = render_report(&large);
    assert!(report.contains("return a smaller value"));
    assert!(report.contains("[2 tool calls,"));
    assert!(report.len() <= MAX_REPORT_BYTES);
}

#[test]
fn timeout_defaults_only_when_omitted() {
    let omitted: CodemodeInput = serde_json::from_value(json!({"code": "return 1;"})).unwrap();
    assert_eq!(omitted.effective_timeout().unwrap(), Duration::from_secs(300));
    for valid in [1, 300] {
        let input: CodemodeInput = serde_json::from_value(json!({"code": "return 1;", "timeout": valid})).unwrap();
        assert_eq!(input.effective_timeout().unwrap(), Duration::from_secs(valid));
    }
    for invalid in [Value::Null, json!("1"), json!(1.5), json!(-1), json!(0), json!(301)] {
        assert!(
            serde_json::from_value::<CodemodeInput>(json!({"code": "return 1;", "timeout": invalid}))
                .map_err(anyhow::Error::from)
                .and_then(|input| input.effective_timeout())
                .is_err()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_honors_the_short_codemode_deadline() {
    let registry = registry().await;
    let err = registry.execute(
        "codemode",
        json!({"code": "while (true) {}", "timeout": 1}),
        ctx("codemode-short-deadline"),
    );
    let outcome = tokio::time::timeout(Duration::from_secs(5), err)
        .await
        .expect("configured deadline must expire well before the default")
        .expect_err("busy script should return a deadline error");
    assert!(outcome.to_string().contains("timed out"), "{outcome:#}");
}
