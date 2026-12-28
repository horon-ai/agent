//! Acceptance-oriented tests: real TCP HTTP/SSE servers and the public client.
//! No transport mocks or external network services are used.
use super::*;
use crate::mcp::client::McpClient;
use crate::mcp::protocol::ContentBlock;
use serde_json::json;
use std::sync::atomic::AtomicUsize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Debug)]
struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Value,
}

#[derive(Clone)]
struct Plan {
    legacy: bool,
    fallback_status: u16,
    post_sse: bool,
    endpoint: Option<String>,
    omit_endpoint: bool,
    initialize_status: Option<u16>,
    redirect: Option<String>,
    notification_status: u16,
    protocol_version: String,
    get_content_type: String,
    /// Split `tools/list` into two pages; the second names itself as the next.
    paged_tools: bool,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            legacy: false,
            fallback_status: 405,
            post_sse: false,
            endpoint: None,
            omit_endpoint: false,
            initialize_status: None,
            redirect: None,
            notification_status: 202,
            protocol_version: "2025-06-18".to_string(),
            get_content_type: "text/event-stream".to_string(),
            paged_tools: false,
        }
    }
}

impl Plan {
    fn sse() -> Self {
        Self {
            legacy: true,
            ..Self::default()
        }
    }
}

struct FixtureState {
    plan: Plan,
    requests: std::sync::Mutex<Vec<HttpRequest>>,
    initialized: AtomicBool,
    ordering_violation: AtomicBool,
    active_streams: AtomicUsize,
    disconnected_streams: AtomicUsize,
    sse_tx: std::sync::Mutex<Option<mpsc::Sender<Value>>>,
}

struct Fixture {
    url: String,
    state: Arc<FixtureState>,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    async fn start(plan: Plan) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let state = Arc::new(FixtureState {
            plan,
            requests: std::sync::Mutex::new(Vec::new()),
            initialized: AtomicBool::new(false),
            ordering_violation: AtomicBool::new(false),
            active_streams: AtomicUsize::new(0),
            disconnected_streams: AtomicUsize::new(0),
            sse_tx: std::sync::Mutex::new(None),
        });
        let owned_state = Arc::clone(&state);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (socket, _) = accepted.unwrap();
                        let state = Arc::clone(&owned_state);
                        connections.spawn(async move {
                            let _ = serve(socket, state).await;
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {},
                }
            }
        });
        Self { url, state, task }
    }

    fn config(&self, transport: &str) -> McpServerConfig {
        serde_json::from_value(json!({
            "type": transport,
            "url": self.url,
            "headers": {"Authorization":"Bearer fixture-secret", "X-Api-Key":"custom-secret"},
            "timeout_secs": 3
        }))
        .unwrap()
    }

    async fn connect(&self, transport: &str) -> McpClient {
        tokio::time::timeout(
            Duration::from_secs(5),
            McpClient::connect("local-fixture".into(), &self.config(transport)),
        )
        .await
        .unwrap()
        .unwrap()
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

async fn parse_request(socket: TcpStream) -> Result<(HttpRequest, TcpStream)> {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let mut first = line.split_whitespace();
    let method = first.next().context("method")?.to_string();
    let path = first.next().context("path")?.to_string();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line).await?;
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').context("header")?;
        headers.insert(key.to_ascii_lowercase(), value.trim().to_string());
    }
    let size = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    let body = if size == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((
        HttpRequest {
            method,
            path,
            headers,
            body,
        },
        reader.into_inner(),
    ))
}

async fn response(socket: &mut TcpStream, status: u16, content_type: &str, body: &str, extra: &str) -> Result<()> {
    let headers = format!(
        "HTTP/1.1 {status} Fixture\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
        body.len()
    );
    socket.write_all(headers.as_bytes()).await?;
    socket.write_all(body.as_bytes()).await?;
    Ok(())
}

async fn open_stream(socket: &mut TcpStream, content_type: &str) -> Result<()> {
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").as_bytes()).await?;
    Ok(())
}

async fn chunk(socket: &mut TcpStream, data: &[u8]) -> Result<()> {
    socket.write_all(format!("{:x}\r\n", data.len()).as_bytes()).await?;
    socket.write_all(data).await?;
    socket.write_all(b"\r\n").await?;
    Ok(())
}

struct ActiveStream(Arc<FixtureState>);
impl ActiveStream {
    fn new(state: &Arc<FixtureState>) -> Self {
        state.active_streams.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(state))
    }
}
impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.0.active_streams.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn until_disconnect(socket: &mut TcpStream, state: &Arc<FixtureState>) -> Result<()> {
    let _active = ActiveStream::new(state);
    let mut byte = [0];
    let _ = socket.read(&mut byte).await?;
    state.disconnected_streams.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

async fn serve(socket: TcpStream, state: Arc<FixtureState>) -> Result<()> {
    let (request, mut socket) = parse_request(socket).await?;
    state.requests.lock().unwrap().push(request.clone());
    let plan = &state.plan;
    if request.method == "DELETE" {
        return response(&mut socket, 405, "text/plain", "", "").await;
    }
    if request.method == "GET" {
        open_stream(&mut socket, &plan.get_content_type).await?;
        let (tx, mut rx) = mpsc::channel::<Value>(32);
        *state.sse_tx.lock().unwrap() = Some(tx);
        if !plan.omit_endpoint {
            let endpoint = plan.endpoint.as_deref().unwrap_or("/messages?session=legacy");
            chunk(
                &mut socket,
                format!("\u{feff}: keepalive\r\nevent: endpoint\r\ndata: {endpoint}\r\n\r\n").as_bytes(),
            )
            .await?;
        }
        let _active = ActiveStream::new(&state);
        let mut byte = [0];
        loop {
            tokio::select! {
                read = socket.read(&mut byte) => {
                    let _ = read?;
                    state.disconnected_streams.fetch_add(1, Ordering::SeqCst);
                    break;
                }
                item = rx.recv() => {
                    let Some(item) = item else { break };
                    chunk(&mut socket, format!("event: message\ndata: {item}\n\n").as_bytes()).await?;
                }
            }
        }
        return Ok(());
    }
    let method = request.body.get("method").and_then(Value::as_str).unwrap_or("");
    if plan.legacy && request.path == "/mcp" {
        return response(&mut socket, plan.fallback_status, "text/plain", "legacy endpoint", "").await;
    }
    if method == "initialize"
        && let Some(status) = plan.initialize_status
    {
        let location = plan
            .redirect
            .as_ref()
            .map(|url| format!("Location: {url}\r\n"))
            .unwrap_or_default();
        return response(&mut socket, status, "text/plain", "initialization rejected", &location).await;
    }
    if method == "notifications/initialized" {
        tokio::time::sleep(Duration::from_millis(40)).await;
        state.initialized.store(true, Ordering::SeqCst);
        return response(&mut socket, plan.notification_status, "text/plain", "", "").await;
    }
    if method == "notifications/cancelled" {
        return response(&mut socket, 500, "text/plain", "", "").await;
    }
    if method != "initialize" && !state.initialized.load(Ordering::SeqCst) {
        state.ordering_violation.store(true, Ordering::SeqCst);
    }
    let id = request.body.get("id").and_then(Value::as_u64).unwrap_or(0);
    let tool = request
        .body
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    if tool == "hang" {
        open_stream(&mut socket, "text/event-stream").await?;
        return until_disconnect(&mut socket, &state).await;
    }
    if tool == "slow" {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    match tool {
        "expire" => return response(&mut socket, 404, "text/plain", "session gone", "").await,
        "invalid-json" => return response(&mut socket, 200, "application/json", "{bad", "").await,
        "empty" => return response(&mut socket, 200, "application/json", "", "").await,
        "accepted" => return response(&mut socket, 202, "text/plain", "", "").await,
        "wrong-type" => {
            return response(&mut socket, 200, "text/html", "<html>no</html>", "").await;
        }
        "oversized-json" => {
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", MAX_RESPONSE_BYTES + 1).as_bytes()).await?;
            return until_disconnect(&mut socket, &state).await;
        }
        "oversized-chunked" | "oversized-sse" => {
            open_stream(
                &mut socket,
                if tool == "oversized-sse" {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .await?;
            for _ in 0..129 {
                chunk(&mut socket, &vec![b'x'; 64 * 1024]).await?;
            }
            return until_disconnect(&mut socket, &state).await;
        }
        _ => {}
    }
    let result = match method {
        "initialize" => {
            json!({"protocolVersion":plan.protocol_version,"capabilities":{"tools":{},"resources":{"listChanged":true},"prompts":{"listChanged":true}},"serverInfo":{"name":"localhost","version":"1"}})
        }
        "resources/list" => {
            let n = state
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.body["method"] == "resources/list")
                .count();
            json!({"resources":[{"uri":format!("mem://r{n}"),"name":format!("r{n}")}]})
        }
        "prompts/list" => {
            let n = state
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.body["method"] == "prompts/list")
                .count();
            json!({"prompts":[{"name":format!("p{n}")}]})
        }
        "tools/list" if plan.paged_tools => {
            let name = match request.body.pointer("/params/cursor").and_then(Value::as_str) {
                None => "first",
                Some("page-2") => "second",
                Some(other) => panic!("unknown cursor {other}"),
            };
            json!({"tools":[{"name":name,"inputSchema":{"type":"object"}}],"nextCursor":"page-2"})
        }
        "tools/list" => {
            json!({"tools":[{"name":"echo","description":"fixture","inputSchema":{"type":"object"}}]})
        }
        "tools/call" if tool == "fail" => {
            json!({"content":[{"type":"text","text":"tool failed"}],"isError":true})
        }
        "tools/call" => {
            json!({"content":[{"type":"text","text":request.body.pointer("/params/arguments").unwrap().to_string()}]})
        }
        _ => json!({}),
    };
    let mut reply = json!({"jsonrpc":"2.0","id":id,"result":result});
    if tool == "wrong-id" {
        reply["id"] = json!(id + 5000);
    }
    if tool == "invalid-envelope" {
        reply["jsonrpc"] = json!("1.0");
    }
    if tool == "server-error" {
        reply = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"bad arguments"}});
    }
    if plan.legacy {
        let tx = state.sse_tx.lock().unwrap().clone().context("SSE channel")?;
        tx.send(reply).await?;
        return response(&mut socket, 202, "text/plain", "", "").await;
    }
    let session = if method == "initialize" {
        "Mcp-Session-Id: fixture-session\r\n"
    } else if tool == "session-rotate" {
        "Mcp-Session-Id: malicious-rotation\r\n"
    } else {
        ""
    };
    if plan.post_sse {
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n{session}\r\n").as_bytes()).await?;
        let event = format!(
            "\u{feff}: comment\revent: message\rdata: {{\rdata: \"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\r\rdata: {reply}\r\r"
        );
        // Deliberately fragment CRLF and UTF-8 across actual HTTP chunks.
        for fragment in event.as_bytes().chunks(7) {
            chunk(&mut socket, fragment).await?;
        }
        socket.write_all(b"0\r\n\r\n").await?;
        return Ok(());
    }
    response(
        &mut socket,
        200,
        "application/json; charset=utf-8",
        &reply.to_string(),
        session,
    )
    .await
}

async fn wait_until(predicate: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture condition did not become true");
}

fn text(result: crate::mcp::protocol::ToolCallResult) -> String {
    match result.content.into_iter().next().unwrap() {
        ContentBlock::Text { text } => text,
        other => panic!("expected text, got {other:?}"),
    }
}

#[tokio::test]
async fn public_json_connect_list_call_refresh_and_shutdown() {
    let fixture = Fixture::start(Plan::default()).await;
    let mut client = fixture.connect("http").await;
    assert!(client.is_remote());
    assert!(client.is_running());
    assert_eq!(client.server_info().unwrap().name, "localhost");
    assert_eq!(client.tools()[0].name, "echo");
    assert_eq!(
        text(client.call_tool("echo", json!({"word":"héllo"})).await.unwrap()),
        "{\"word\":\"héllo\"}"
    );
    assert_eq!(text(client.call_tool("echo", Value::Null).await.unwrap()), "{}");
    client.refresh_tools().await.unwrap();
    client.call_tool("session-rotate", json!({})).await.unwrap();
    client.call_tool("echo", json!({})).await.unwrap();
    assert!(!fixture.state.ordering_violation.load(Ordering::SeqCst));
    let handle = client.handle();
    client.shutdown().await;
    assert!(!client.is_running());
    assert!(handle.call_tool("echo", json!({})).await.is_err());
    let requests = fixture.requests();
    assert_eq!(requests[0].body["method"], "initialize");
    assert!(!requests[0].headers.contains_key(SESSION_HEADER));
    for request in requests.iter().skip(1) {
        assert_eq!(
            request.headers.get(SESSION_HEADER).map(String::as_str),
            Some("fixture-session")
        );
        assert_eq!(
            request.headers.get(PROTOCOL_HEADER).map(String::as_str),
            Some("2025-06-18")
        );
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("Bearer fixture-secret")
        );
    }
    assert_eq!(requests.last().unwrap().method, "DELETE");
}

#[tokio::test]
async fn legacy_endpoint_cross_origin_and_redirects_never_leak_headers() {
    let attacker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let attacker_url = format!("http://{}/steal", attacker.local_addr().unwrap());
    for plan in [
        Plan {
            endpoint: Some(attacker_url.clone()),
            ..Plan::sse()
        },
        Plan {
            initialize_status: Some(307),
            redirect: Some(attacker_url.clone()),
            ..Plan::default()
        },
    ] {
        let fixture = Fixture::start(plan.clone()).await;
        let result = McpClient::connect(
            "secure".into(),
            &fixture.config(if plan.legacy { "sse" } else { "http" }),
        )
        .await;
        assert!(result.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), attacker.accept())
                .await
                .is_err(),
            "server-selected origin received a credential-bearing request"
        );
        if plan.legacy {
            wait_until(|| fixture.state.active_streams.load(Ordering::SeqCst) == 0).await;
        }
    }
}

#[tokio::test]
async fn dynamic_connect_reconnects_after_transport_drop_and_forgets_on_disconnect() {
    let fixture = Fixture::start(Plan::sse()).await;
    let manager = crate::mcp::McpManager::with_config(crate::mcp::McpConfig::default());
    manager.connect("adhoc", &fixture.config("sse")).await.unwrap();

    let first = manager.call_tool("adhoc", "echo", json!({"n": 1})).await.unwrap();
    assert_eq!(text(first), r#"{"n":1}"#);

    // Drop the SSE stream so the transport closes unexpectedly (simulating a crash).
    fixture.state.sse_tx.lock().unwrap().take();
    wait_until(|| fixture.state.active_streams.load(Ordering::SeqCst) == 0).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !manager.connected_servers().await.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The next call must reconnect using the remembered dynamic config and succeed.
    let second = manager.call_tool("adhoc", "echo", json!({"n": 2})).await.unwrap();
    assert_eq!(text(second), r#"{"n":2}"#);

    // An intentional disconnect must forget the ad-hoc config and never resurrect it.
    manager.disconnect("adhoc").await.unwrap();
    assert!(manager.call_tool("adhoc", "echo", json!({"n": 3})).await.is_err());
}

#[tokio::test]
async fn mcp_tool_sets_failed_verdict_only_when_server_reports_is_error() {
    use horon_agent_tool_core::{Tool, ToolContext, ToolExecutionMode};
    use horon_agent_tool_types::ToolVerdict;
    use tokio::sync::RwLock;

    let fixture = Fixture::start(Plan::default()).await;
    let manager = Arc::new(RwLock::new(crate::mcp::McpManager::with_config(
        crate::mcp::McpConfig::default(),
    )));
    manager
        .read()
        .await
        .connect("srv", &fixture.config("http"))
        .await
        .unwrap();

    let ctx = || ToolContext {
        session_id: "s-mcp-verdict".into(),
        message_id: "m1".into(),
        tool_call_id: "tc1".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let fail_tool = crate::mcp::McpTool::new(
        "srv".into(),
        crate::mcp::McpToolDef {
            name: "fail".into(),
            description: None,
            input_schema: json!({"type": "object"}),
        },
        Arc::clone(&manager),
    );
    let failed = fail_tool.execute(json!({}), ctx()).await.unwrap();
    assert_eq!(failed.verdict, Some(ToolVerdict::Failed));
    assert_eq!(failed.output, "Error: tool failed");

    let ok_tool = crate::mcp::McpTool::new(
        "srv".into(),
        crate::mcp::McpToolDef {
            name: "echo".into(),
            description: None,
            input_schema: json!({"type": "object"}),
        },
        Arc::clone(&manager),
    );
    let ok = ok_tool.execute(json!({"ok": true}), ctx()).await.unwrap();
    assert_eq!(ok.verdict, None);
    assert_eq!(ok.output, r#"{"ok":true}"#);
}

#[tokio::test]
async fn a_tool_list_is_read_to_its_last_page() {
    let fixture = Fixture::start(Plan {
        paged_tools: true,
        ..Plan::default()
    })
    .await;
    let mut client = fixture.connect("http").await;
    let names: Vec<String> = client.tools().into_iter().map(|tool| tool.name).collect();
    // The cursor that comes back twice ends the list instead of looping.
    assert_eq!(names, ["first", "second"]);
    client.shutdown().await;
}

#[tokio::test]
async fn a_call_nobody_waits_for_is_cancelled_on_the_server() {
    let fixture = Fixture::start(Plan::default()).await;
    let mut client = fixture.connect("http").await;
    let sent = |method: &str| {
        fixture
            .requests()
            .into_iter()
            .find(|request| request.body["method"] == method)
            .map(|request| request.body)
    };
    let abandoned = tokio::spawn({
        let handle = client.handle();
        async move { handle.call_tool("hang", json!({})).await }
    });
    wait_until(|| sent("tools/call").is_some()).await;
    abandoned.abort();
    wait_until(|| sent("notifications/cancelled").is_some()).await;
    assert_eq!(
        sent("notifications/cancelled").unwrap()["params"]["requestId"],
        sent("tools/call").unwrap()["id"]
    );
    // The fixture refuses the notice with HTTP 500, which must not cost the
    // connection, and an answered call sends none.
    assert_eq!(text(client.call_tool("echo", json!({})).await.unwrap()), "{}");
    client.shutdown().await;
    let notices = fixture
        .requests()
        .iter()
        .filter(|request| request.body["method"] == "notifications/cancelled")
        .count();
    assert_eq!(notices, 1);
}

#[tokio::test]
async fn remote_list_changed_notifications_invalidate_resource_and_prompt_caches() {
    let fixture = Fixture::start(Plan {
        legacy: true,
        ..Plan::default()
    })
    .await;
    let mut client = fixture.connect("sse").await;
    let handle = client.handle();
    let mut notes = handle.take_notifications().expect("notification receiver");

    let r1 = handle.list_resources().await.unwrap();
    let r1_cached = handle.list_resources().await.unwrap();
    assert_eq!(r1[0].uri, "mem://r1");
    assert_eq!(r1_cached[0].uri, "mem://r1");

    let p1 = handle.list_prompts().await.unwrap();
    let p1_cached = handle.list_prompts().await.unwrap();
    assert_eq!(p1[0].name, "p1");
    assert_eq!(p1_cached[0].name, "p1");

    // Push server-initiated list_changed notifications over the SSE channel.
    let tx = fixture.state.sse_tx.lock().unwrap().clone().expect("SSE channel open");
    tx.send(json!({"jsonrpc":"2.0","method":"notifications/resources/list_changed"}))
        .await
        .unwrap();
    tx.send(json!({"jsonrpc":"2.0","method":"notifications/prompts/list_changed"}))
        .await
        .unwrap();

    // Both notifications arrive after their caches are cleared.
    let first = tokio::time::timeout(Duration::from_secs(5), notes.recv())
        .await
        .expect("first notification")
        .expect("channel open");
    let second = tokio::time::timeout(Duration::from_secs(5), notes.recv())
        .await
        .expect("second notification")
        .expect("channel open");
    assert_eq!(
        [first.as_str(), second.as_str()],
        [
            "notifications/resources/list_changed",
            "notifications/prompts/list_changed"
        ]
    );

    let r2 = handle.list_resources().await.unwrap();
    let p2 = handle.list_prompts().await.unwrap();
    assert_eq!(r2[0].uri, "mem://r2");
    assert_eq!(p2[0].name, "p2");
    client.shutdown().await;
}
