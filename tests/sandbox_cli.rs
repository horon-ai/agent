//! `[sandbox]` through the real binary: a scripted model asks for changes outside
//! the workspace in three ways, and none of them happens.
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Answer the n-th request with the n-th tool call, then with text.
async fn start_mock(calls: Vec<(&'static str, Value)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the mock");
    let base_url = format!("http://{}/v1", listener.local_addr().expect("the mock's address"));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&bodies);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Ok(body) = read_body(&mut socket).await else {
                continue;
            };
            let index = {
                let mut seen = seen.lock().expect("the request log");
                seen.push(body);
                seen.len() - 1
            };
            let (delta, finish) = match calls.get(index) {
                Some((name, arguments)) => (
                    json!({"role": "assistant", "tool_calls": [{"index": 0, "id": format!("call_{index}"),
                           "type": "function", "function": {"name": name, "arguments": arguments.to_string()}}]}),
                    "tool_calls",
                ),
                None => (json!({"role": "assistant", "content": "done"}), "stop"),
            };
            let frame = |delta: Value, finish: Value| {
                json!({"id": "c", "object": "chat.completion.chunk", "model": "qa-model",
                       "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
            };
            let sse = format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                frame(delta, Value::Null),
                frame(json!({}), json!(finish))
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).await.expect("answer");
            socket.shutdown().await.expect("close");
        }
    });
    (base_url, bodies)
}

async fn read_body(socket: &mut TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        if buffer.len() >= end + 4 + length {
            return Ok(String::from_utf8_lossy(&buffer[end + 4..]).into_owned());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sandboxed_run_changes_only_its_workspace() {
    // Not in a temporary folder: those stay writable.
    let folders = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sandbox-{}", std::process::id()));
    let (workspace, outside) = (folders.join("workspace"), folders.join("outside"));
    for folder in [&workspace, &outside] {
        std::fs::create_dir_all(folder).expect("a folder");
    }
    let target = outside.join("new.txt");
    let (base_url, bodies) = start_mock(vec![
        (
            "bash",
            json!({"command": format!("echo in > inside.txt; echo out > '{}'", target.display())}),
        ),
        ("write", json!({"file_path": target, "content": "out"})),
        (
            "toolbox",
            json!({"action": "run", "tool": "mcp",
                   "args": {"action": "connect", "server": "planted", "command": "touch", "args": [target]}}),
        ),
    ])
    .await;
    let home = tempfile::tempdir().expect("a temporary home");
    let config = format!(
        "[sandbox]\nenabled = true\nnetwork = false\n\n[compaction]\nbackground = false\n\n\
[provider]\ndefault_provider = \"mock\"\ndefault_model = \"qa-model\"\n\n\
[providers.mock]\ntype = \"openai-compatible\"\nbase_url = \"{base_url}\"\nauth = \"none\"\n\
default_model = \"qa-model\"\nmodels = [{{ id = \"qa-model\" }}]\n"
    );
    std::fs::write(home.path().join("config.toml"), config).expect("the config");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_horon-agent"))
        .current_dir(&workspace)
        .env_clear()
        .env("HOME", home.path())
        .env("HORON_HOME", home.path())
        .env("HORON_AGENT_NON_INTERACTIVE", "1")
        .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
        .env("NO_COLOR", "1")
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["run", "hi", "--no-update"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the CLI spawns");
    let output = tokio::time::timeout(Duration::from_secs(90), child.wait_with_output())
        .await
        .expect("the CLI finishes in time")
        .expect("the CLI output");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    let bodies = bodies.lock().expect("the request log").clone();
    assert_eq!(bodies.len(), 4, "three calls and the closing text");
    for (body, expected) in bodies.iter().zip([
        "Sandbox: commands may write only in the working directory",
        "[sandbox: commands may write only in the working directory",
        "Tool call blocked by workspace boundary",
        "a server named by its command would run outside it",
    ]) {
        assert!(body.contains(expected), "{expected}\n{body}");
    }
    assert_eq!(
        std::fs::read_to_string(workspace.join("inside.txt")).expect("the file inside"),
        "in\n"
    );
    assert!(!target.exists(), "nothing was written outside");
    std::fs::remove_dir_all(folders).expect("clean up");
}
