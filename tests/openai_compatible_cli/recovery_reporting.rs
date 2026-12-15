use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn dropped_stream_recovery_does_not_append_a_replayed_prefix() {
    const PREFIX: &str = "검증 완료: 성 위";
    for (mode, restarted, interleaved_usage) in [
        (None, true, false),
        (Some("--json"), true, false),
        (Some("--ndjson"), true, false),
        (Some("--ndjson"), false, false),
        (Some("--ndjson"), true, true),
    ] {
        let home = Home::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        home.write_config(&format!("http://{}/v1", listener.local_addr().unwrap()));
        let provider = tokio::spawn(async move {
            for recover in [false, true] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await.unwrap();
                if recover {
                    assert!(request.body.contains("previous response ended unexpectedly"));
                }
                let mut body = String::new();
                let emit = |body: &mut String, delta, finish| {
                    let frame = json!({
                        "id": "qa", "object": "chat.completion.chunk", "model": "qa-model",
                        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
                    });
                    body.push_str(&format!("data: {frame}\n\n"));
                };
                if !recover || restarted {
                    emit(&mut body, json!({"content": "검증 완료:"}), Value::Null);
                    if recover && interleaved_usage {
                        let frame = json!({
                            "id": "qa", "object": "chat.completion.chunk", "model": "qa-model",
                            "choices": [], "usage": {"prompt_tokens": 24, "completion_tokens": 2, "total_tokens": 26},
                        });
                        body.push_str(&format!("data: {frame}\n\n"));
                    }
                    emit(&mut body, json!({"content": " 성 위"}), Value::Null);
                }
                if recover {
                    emit(&mut body, json!({"content": " 이어짐"}), Value::Null);
                    emit(&mut body, json!({}), json!("stop"));
                    body.push_str("data: [DONE]\n\n");
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        let mut args = vec![
            "run",
            "stream continuation",
            "--no-update",
            "--no-session",
            "--tool-profile",
            "none",
        ];
        args.extend(mode);
        let output = home.run_with_env(&args, &[("HORON_AGENT_RUN_AUTO_POKE", "0")]).await;
        tokio::time::timeout(Duration::from_secs(2), provider)
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let stdout = text(&output.stdout);
        match mode {
            Some("--json") => {
                let value: Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(value["text"], format!("{PREFIX} 이어짐"));
            }
            Some("--ndjson") => {
                let rows: Vec<Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
                let deltas: String = rows
                    .iter()
                    .filter(|row| row["type"] == "text_delta")
                    .filter_map(|row| row["text"].as_str())
                    .collect();
                assert_eq!(deltas, format!("{PREFIX} 이어짐"));
                assert_eq!(rows.last().unwrap()["text"], deltas);
            }
            _ => {
                assert_eq!(stdout.matches(PREFIX).count(), 1, "{stdout}");
                assert!(stdout.contains("이어짐"));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ndjson_tool_exit_keeps_the_shell_process_status() {
    let home = Home::new();
    let mock = Mock::start_with_tool("bash", r#"{"command":"exit 7"}"#).await;
    home.write_config(&mock.base_url);
    let output = home
        .run_with_env(
            &[
                "run",
                "report shell status",
                "--ndjson",
                "--no-session",
                "--no-update",
                "--no-pty",
                "--tools",
                "bash",
            ],
            &[("HORON_AGENT_RUN_AUTO_POKE", "0")],
        )
        .await;
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let rows: Vec<Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let end = rows
        .iter()
        .position(|row| row["type"] == "tool_exit")
        .expect("typed shell outcome");
    assert_eq!(rows[end]["exit_code"], 7);
    assert_eq!(rows[end]["backgrounded"], false);
    assert_eq!(rows[end + 1]["type"], "tool_done");
    assert_eq!(rows[end + 1]["id"], rows[end]["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_retains_usage_reported_before_drop_without_guessing_a_total() {
    for (mode, continuation_reports_usage) in [
        (None, false),
        (Some("--json"), false),
        (Some("--ndjson"), false),
        (Some("--ndjson"), true),
    ] {
        let home = Home::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        home.write_config(&format!("http://{}/v1", listener.local_addr().unwrap()));
        let provider = tokio::spawn(async move {
            for recover in [false, true] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await.unwrap();
                if recover {
                    assert!(request.body.contains("previous response ended unexpectedly"));
                }
                let mut body = String::new();
                let mut emit = |delta, finish, usage| {
                    let frame = json!({
                        "id": "qa", "object": "chat.completion.chunk", "model": "qa-model",
                        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
                        "usage": usage,
                    });
                    body.push_str(&format!("data: {frame}\n\n"));
                };
                if recover {
                    emit(json!({"content": "continues"}), Value::Null, Value::Null);
                    let usage = if continuation_reports_usage {
                        json!({"prompt_tokens": 7, "completion_tokens": 3})
                    } else {
                        Value::Null
                    };
                    emit(json!({}), json!("stop"), usage);
                    body.push_str("data: [DONE]\n\n");
                } else {
                    emit(json!({"content": "text "}), Value::Null, Value::Null);
                    emit(
                        json!({}),
                        Value::Null,
                        json!({"prompt_tokens": 15, "completion_tokens": 5}),
                    );
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        let mut args = vec![
            "run",
            "stream continuation",
            "--no-update",
            "--no-session",
            "--tool-profile",
            "none",
        ];
        args.extend(mode);
        let output = home.run_with_env(&args, &[("HORON_AGENT_RUN_AUTO_POKE", "0")]).await;
        tokio::time::timeout(Duration::from_secs(2), provider)
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let stdout = text(&output.stdout);
        match mode {
            Some("--json") => {
                let rows: Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(rows["text"], "text continues");
                assert_eq!(rows["usage"]["input_tokens"], 15);
                assert_eq!(rows["usage"]["output_tokens"], 5);
            }
            Some("--ndjson") => {
                let rows: Vec<Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
                let usage: Vec<_> = rows.iter().filter(|row| row["type"] == "tokens").collect();
                assert_eq!(usage.len(), if continuation_reports_usage { 2 } else { 1 });
                assert_eq!(usage[0]["input"], 15);
                assert_eq!(usage[0]["output"], 5);
                let done = rows.last().unwrap();
                assert_eq!(done["text"], "text continues");
                let (input, output) = if continuation_reports_usage { (7, 3) } else { (15, 5) };
                assert_eq!(done["usage"]["input_tokens"], input);
                assert_eq!(done["usage"]["output_tokens"], output);
            }
            _ => assert_eq!(stdout.matches("[Tokens] upload: 15 download: 5").count(), 1, "{stdout}"),
        }
    }
}
