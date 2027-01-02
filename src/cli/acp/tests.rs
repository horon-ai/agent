use super::prompt::*;
use super::*;
use std::path::Path;

mod effort_options;
mod golden;

fn event(value: Value) -> ServerEvent {
    serde_json::from_value(value.clone()).unwrap_or_else(|err| panic!("not a ServerEvent ({err}): {value}"))
}

/// (name, events before the end, cancel recorded, how the stream ended, expected)
type StopCase = (
    &'static str,
    Vec<ServerEvent>,
    bool,
    TurnEnd,
    Result<StopReason, String>,
);

#[test]
fn stop_reason_mapping_table() {
    let stopped = |reason: &str, provider: Option<&str>| {
        let mut value = json!({"type":"turn_stopped","reason":reason,"message":format!("{reason} stop")});
        if let Some(provider) = provider {
            value["provider_stop_reason"] = json!(provider);
        }
        event(value)
    };
    let guardrail = |stop: &str| event(json!({"type":"provider_guardrail","stop_reason":stop,"message":"m"}));
    let done = || TurnEnd::Done;
    let error = || TurnEnd::Error("provider exploded".to_string());
    let cases: Vec<StopCase> = vec![
        ("done", vec![], false, done(), Ok(StopReason::EndTurn)),
        (
            "interrupted event",
            vec![ServerEvent::Interrupted],
            false,
            done(),
            Ok(StopReason::Cancelled),
        ),
        ("cancel recorded", vec![], true, done(), Ok(StopReason::Cancelled)),
        ("error after cancel", vec![], true, error(), Ok(StopReason::Cancelled)),
        (
            "failure after cancel",
            vec![stopped("failure", None)],
            true,
            error(),
            Ok(StopReason::Cancelled),
        ),
        (
            "abandoned after cancel",
            vec![],
            true,
            TurnEnd::Abandoned,
            Ok(StopReason::Cancelled),
        ),
        (
            "guardrail stop",
            vec![stopped("provider_guardrail", None)],
            false,
            done(),
            Ok(StopReason::Refusal),
        ),
        (
            "guardrail refusal",
            vec![guardrail("refusal")],
            false,
            done(),
            Ok(StopReason::Refusal),
        ),
        (
            "guardrail content filter",
            vec![guardrail("content_filter")],
            false,
            done(),
            Ok(StopReason::Refusal),
        ),
        (
            "guardrail empty output",
            vec![guardrail("end_turn")],
            false,
            done(),
            Ok(StopReason::EndTurn),
        ),
        (
            "limit max_tokens",
            vec![stopped("limit_reached", Some("max_tokens"))],
            false,
            done(),
            Ok(StopReason::MaxTokens),
        ),
        (
            "limit max_output_tokens",
            vec![stopped("limit_reached", Some("max_output_tokens"))],
            false,
            done(),
            Ok(StopReason::MaxTokens),
        ),
        (
            "limit length",
            vec![stopped("limit_reached", Some("length"))],
            false,
            done(),
            Ok(StopReason::MaxTokens),
        ),
        (
            "limit incomplete",
            vec![stopped("limit_reached", Some("incomplete"))],
            false,
            done(),
            Ok(StopReason::MaxTokens),
        ),
        (
            "limit tool_use",
            vec![stopped("limit_reached", Some("tool_use"))],
            false,
            done(),
            Ok(StopReason::MaxTurnRequests),
        ),
        (
            "limit no provider reason",
            vec![stopped("limit_reached", None)],
            false,
            done(),
            Ok(StopReason::MaxTurnRequests),
        ),
        (
            "limit then failure then error",
            vec![stopped("limit_reached", None), stopped("failure", None)],
            false,
            error(),
            Ok(StopReason::MaxTurnRequests),
        ),
        (
            "interrupted stop",
            vec![stopped("interrupted", None)],
            false,
            done(),
            Ok(StopReason::Cancelled),
        ),
        (
            "interrupt overrides limit",
            vec![stopped("limit_reached", Some("max_tokens")), ServerEvent::Interrupted],
            false,
            done(),
            Ok(StopReason::Cancelled),
        ),
        (
            "failure",
            vec![stopped("failure", None)],
            false,
            error(),
            Err("provider exploded".to_string()),
        ),
        (
            "crash",
            vec![stopped("crash", None)],
            false,
            done(),
            Err("crash stop".to_string()),
        ),
        (
            "unknown reason",
            vec![stopped("something_new", None)],
            false,
            done(),
            Err("something_new stop".to_string()),
        ),
        (
            "plain error",
            vec![],
            false,
            error(),
            Err("provider exploded".to_string()),
        ),
    ];
    for (name, events, cancel_recorded, end, expected) in cases {
        let mut outcome = TurnOutcome::default();
        for event in &events {
            outcome.observe(event);
        }
        assert_eq!(outcome.resolve(cancel_recorded, end), expected, "{name}");
    }
    assert_eq!(
        [
            StopReason::EndTurn,
            StopReason::MaxTokens,
            StopReason::MaxTurnRequests,
            StopReason::Refusal,
            StopReason::Cancelled
        ]
        .map(StopReason::as_str),
        ["end_turn", "max_tokens", "max_turn_requests", "refusal", "cancelled"]
    );
}

pub(super) mod connection_core {
    use super::*;
    use crate::transport::Stream;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
    use tokio::sync::mpsc;
    use tokio::task::JoinHandle;

    const WAIT: Duration = Duration::from_secs(5);

    pub(in crate::cli::acp) async fn within<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(WAIT, future)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    }

    pub(in crate::cli::acp) struct Client {
        pub(in crate::cli::acp) runtime: AcpRuntime,
        input: Option<DuplexStream>,
        output: Lines<BufReader<DuplexStream>>,
        serve: JoinHandle<Result<()>>,
    }

    pub(super) fn start_client() -> Client {
        start_client_with(None)
    }

    /// A client whose daemon connections come from `connector` instead of the
    /// daemon socket, so a test can script the daemon end.
    pub(in crate::cli::acp) fn start_client_with(connector: Option<DaemonConnector>) -> Client {
        start_client_bounded(connector, AttachBounds::default())
    }

    /// [`start_client_with`] whose session catalog is `catalog`, so a v2 resume
    /// reads no host-local store.
    pub(in crate::cli::acp) fn start_client_with_catalog(
        connector: DaemonConnector,
        catalog: SessionCatalog,
    ) -> Client {
        start_client_configured(Some(connector), AttachBounds::default(), Some(catalog))
    }

    /// [`start_client_with`] with the attach deadlines set before the read loop
    /// is spawned, so they apply to the runtime that serves the requests.
    fn start_client_bounded(connector: Option<DaemonConnector>, attach_bounds: AttachBounds) -> Client {
        start_client_configured(connector, attach_bounds, None)
    }

    fn start_client_configured(
        connector: Option<DaemonConnector>,
        attach_bounds: AttachBounds,
        catalog: Option<SessionCatalog>,
    ) -> Client {
        let (output_writer, output_reader) = tokio::io::duplex(1 << 20);
        let (input_writer, input_reader) = tokio::io::duplex(1 << 20);
        let mut runtime = AcpRuntime::new(
            AcpProfile::Standard,
            ProviderChoice::Auto,
            None,
            None,
            Box::new(output_writer),
        );
        runtime.daemon_connector = connector;
        runtime.attach_bounds = attach_bounds;
        runtime.session_catalog = catalog;
        let serve = tokio::spawn(runtime.clone().serve(input_reader));
        Client {
            runtime,
            input: Some(input_writer),
            output: BufReader::new(output_reader).lines(),
            serve,
        }
    }

    impl Client {
        pub(super) async fn send_raw(&mut self, text: &str) {
            let input = self.input.as_mut().expect("stdin open");
            input.write_all(text.as_bytes()).await.unwrap();
            input.flush().await.unwrap();
        }

        pub(in crate::cli::acp) async fn send(&mut self, value: Value) {
            self.send_raw(&format!("{value}\n")).await;
        }

        pub(in crate::cli::acp) async fn recv(&mut self) -> Value {
            let line = within("an ACP output line", self.output.next_line())
                .await
                .unwrap()
                .expect("stdout closed");
            serde_json::from_str(&line).unwrap_or_else(|err| panic!("stdout line is not JSON ({err}): {line}"))
        }

        /// Read lines until the response for "id" arrives; return the lines
        /// before it and the response itself.
        pub(in crate::cli::acp) async fn recv_response(&mut self, id: Value) -> (Vec<Value>, Value) {
            let mut before = Vec::new();
            loop {
                let line = self.recv().await;
                if line.get("method").is_none() && line.get("id") == Some(&id) {
                    return (before, line);
                }
                before.push(line);
            }
        }

        async fn initialize(&mut self) {
            self.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}))
                .await;
            let response = self.recv().await;
            assert_eq!(response["result"]["protocolVersion"], 1, "{response}");
        }

        /// `initialize` selecting protocol version 2. Its v2 `capabilities`
        /// carry the v1 file and terminal markers, which a v2 connection must
        /// never pass to the daemon (IS-3), and the terminal auth marker, which
        /// this build still answers with only the credentials method.
        pub(in crate::cli::acp) async fn initialize_v2(&mut self) {
            self.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":2,
                "info":{"name":"v2-client","version":"1.0.0"},
                "capabilities":{
                    "fs":{"readTextFile":true,"writeTextFile":true},
                    "terminal":true,
                    "auth":{"terminal":{}}}}}))
                .await;
            let response = self.recv().await;
            assert_eq!(response["result"]["protocolVersion"], 2, "{response}");
            assert_eq!(
                response["result"]["authMethods"].as_array().map(Vec::len),
                Some(1),
                "the v2 auth.terminal marker adds no method: {response}"
            );
        }

        /// The kill switch, set before `initialize` answers anything.
        pub(super) fn disable_v2(&self) {
            self.runtime.lock_connection().protocol_v2 = false;
        }

        /// A request answered inline by the read loop. Every line written
        /// for input sent before it appears before its answer.
        pub(in crate::cli::acp) async fn barrier(&mut self, tag: &str) -> Vec<Value> {
            let id = json!(format!("barrier-{tag}"));
            self.send(json!({"jsonrpc":"2.0","id":id,"method":"_barrier"})).await;
            let (before, response) = self.recv_response(id).await;
            assert_eq!(response["error"]["code"], JSONRPC_METHOD_NOT_FOUND);
            before
        }

        pub(in crate::cli::acp) async fn close_stdin(mut self) {
            self.input.take();
            within("serve to return on stdin EOF", &mut self.serve)
                .await
                .unwrap()
                .unwrap();
        }
    }

    pub(in crate::cli::acp) struct FakeDaemon {
        frames: mpsc::UnboundedReceiver<String>,
        writer: Arc<tokio::sync::Mutex<crate::transport::WriteHalf>>,
        reader: JoinHandle<()>,
    }

    impl FakeDaemon {
        /// Read the daemon socket, answering `prepare_disconnect` on the way.
        ///
        /// Closing a session releases its attachment before the adapter
        /// answers, so the adapter waits for that reply. The real daemon sends
        /// it immediately; answering it here keeps a scripted test from having
        /// to know about a handshake it is not about, and reading in a task
        /// means the answer lands even while the test waits on ACP output.
        fn spawn(daemon_reader: crate::transport::ReadHalf, daemon_writer: crate::transport::WriteHalf) -> Self {
            let (sender, frames) = mpsc::unbounded_channel();
            let writer = Arc::new(tokio::sync::Mutex::new(daemon_writer));
            let reply_writer = Arc::clone(&writer);
            let reader = tokio::spawn(async move {
                let mut lines = BufReader::new(daemon_reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(request) = serde_json::from_str::<Value>(&line)
                        && request["type"] == "prepare_disconnect"
                    {
                        let done = json!({"type": "done", "id": request["id"]});
                        let mut line = done.to_string();
                        line.push('\n');
                        let mut writer = reply_writer.lock().await;
                        if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                            return;
                        }
                        continue;
                    }
                    if sender.send(line).is_err() {
                        return;
                    }
                }
            });
            Self { frames, writer, reader }
        }

        pub(in crate::cli::acp) async fn next_line(&mut self) -> Option<String> {
            within("a daemon request", self.frames.recv()).await
        }

        pub(in crate::cli::acp) async fn recv(&mut self) -> Value {
            let line = self.next_line().await.expect("adapter closed the daemon socket");
            serde_json::from_str(&line).unwrap()
        }

        pub(in crate::cli::acp) async fn recv_type(&mut self, kind: &str) -> Value {
            loop {
                let request = self.recv().await;
                if request["type"] == kind {
                    return request;
                }
            }
        }

        pub(in crate::cli::acp) async fn emit(&mut self, event: Value) {
            let mut line = event.to_string();
            line.push('\n');
            let mut writer = self.writer.lock().await;
            writer.write_all(line.as_bytes()).await.unwrap();
            writer.flush().await.unwrap();
        }
    }

    impl Drop for FakeDaemon {
        fn drop(&mut self) {
            self.reader.abort();
        }
    }

    /// A daemon connector that hands the test the daemon end of each
    /// connection the runtime opens, in the order it opens them.
    pub(in crate::cli::acp) fn scripted_daemon() -> (DaemonConnector, mpsc::UnboundedReceiver<FakeDaemon>) {
        let (sender, daemons) = mpsc::unbounded_channel();
        let connector: DaemonConnector = Arc::new(move || {
            let sender = sender.clone();
            Box::pin(async move {
                let (adapter_side, daemon_side) = Stream::pair()?;
                let (reader, writer) = adapter_side.into_split();
                let (daemon_reader, daemon_writer) = daemon_side.into_split();
                let _ = sender.send(FakeDaemon::spawn(daemon_reader, daemon_writer));
                Ok((reader, writer))
            })
        });
        (connector, daemons)
    }

    pub(in crate::cli::acp) fn daemon_pair(session_id: &str) -> (DaemonSession, FakeDaemon) {
        let (adapter_side, daemon_side) = Stream::pair().unwrap();
        let (reader, writer) = adapter_side.into_split();
        let (daemon_reader, daemon_writer) = daemon_side.into_split();
        (
            DaemonSession::new(session_id.to_string(), reader, writer, 10),
            FakeDaemon::spawn(daemon_reader, daemon_writer),
        )
    }

    pub(super) async fn attach_fake_session(client: &Client, session_id: &str) -> (Arc<DaemonSession>, FakeDaemon) {
        let (session, daemon) = daemon_pair(session_id);
        let session = Arc::new(session);
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert(session_id.to_string(), Arc::clone(&session));
        (session, daemon)
    }

    /// Offer models `m0`..`m{count-1}`, so set_config_option accepts them.
    pub(in crate::cli::acp) async fn offer_models(session: &DaemonSession, count: usize) {
        *session.ui_state.lock().await = SessionUiState {
            model: Some("m0".to_string()),
            available_models: (0..count).map(|index| format!("m{index}")).collect(),
            ..SessionUiState::default()
        };
    }

    pub(in crate::cli::acp) fn prompt(id: Value, session_id: &str) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"session/prompt",
            "params":{"sessionId":session_id,"prompt":[{"type":"text","text":"hi"}]}})
    }

    #[tokio::test]
    async fn idle_background_result_reaches_only_the_extended_editor() {
        for profile in [AcpProfile::Standard, AcpProfile::Extended] {
            let mut client = start_client();
            client.initialize().await;
            client.runtime.profile = profile;
            let (_session, mut daemon) = attach_bridged_session(&client, "s1").await;
            let notice = json!({"type":"notification", "from_session":"background_task",
                "notification_type":{"kind":"message","scope":"background_task"}, "message":"job finished"});
            daemon.emit(notice).await;
            // Model changes use the same ordered side channel, so seeing this
            // frame also proves a standard client got no preceding extension.
            daemon.emit(json!({"type":"model_changed","id":22,"model":"m2"})).await;
            if profile == AcpProfile::Extended {
                let delivered = client.recv().await;
                assert_eq!(delivered["method"], "_horon_agent/server_event");
                assert_eq!(delivered["params"]["sessionId"], "s1");
                assert_eq!(delivered["params"]["event"]["message"], "job finished");
            }
            let model = client.recv().await;
            assert_eq!(model["params"]["update"]["sessionUpdate"], "config_option_update");
            client.close_stdin().await;
        }
    }

    #[tokio::test]
    async fn negotiate_selects_per_request() {
        let mut v1 = start_client();
        v1.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":1,"clientCapabilities":{"terminal":true}}}))
            .await;
        let first = v1.recv().await;
        assert_eq!(first["result"]["protocolVersion"], 1, "{first}");
        assert_eq!(
            first["result"]["agentInfo"]["version"],
            horon_agent_build_meta::semver()
        );
        assert_eq!(first["result"]["agentCapabilities"]["loadSession"], true, "{first}");
        assert!(
            first["result"].get("info").is_none(),
            "the v1 result has no info: {first}"
        );
        // The v1 surface keeps the methods v2 removes.
        v1.send(request(
            json!(1),
            "session/set_mode",
            json!({"sessionId":"gone","modeId":"auto"}),
        ))
        .await;
        let kept = v1.recv().await;
        assert_ne!(
            kept["error"]["code"], JSONRPC_METHOD_NOT_FOUND,
            "v1 keeps session/set_mode: {kept}"
        );
        v1.close_stdin().await;

        let mut v2 = start_client();
        v2.initialize_v2().await;
        v2.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":99,
            "info":{"name":"newer","version":"9.9.9"},
            "unknown":true}}))
            .await;
        let newer = v2.recv().await;
        assert_eq!(newer["result"]["protocolVersion"], 2, "{newer}");
        assert_eq!(newer["result"]["info"]["title"], "HoronAgent", "{newer}");
        assert!(
            newer["result"]["capabilities"]["session"]["prompt"]["image"].is_object(),
            "{newer}"
        );
        assert!(
            newer["result"]["capabilities"].get("loadSession").is_none(),
            "no boolean markers on v2: {newer}"
        );
        v2.close_stdin().await;
    }

    /// A cancelled prompt answers before the daemon's terminal reply, so the
    /// old turn is still streaming when the next prompt takes the foreground.
    /// None of that tail may reach it: the second prompt answers its own stop
    /// reason and carries only its own frames.
    #[tokio::test]
    async fn cancelled_turn_tail_stays_out_of_the_next_prompt() {
        let mut client = start_client();
        client.initialize().await;
        let (_session, mut daemon) = attach_fake_session(&client, "s1").await;
        client.send(prompt(json!(100), "s1")).await;
        let first = daemon.recv_type("message").await;
        client
            .send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}))
            .await;
        daemon.recv_type("cancel").await;
        daemon
            .emit(json!({"type":"turn_stopped","reason":"interrupted",
                "message":"The turn was interrupted by a cancellation request."}))
            .await;
        let (_, first_response) = client.recv_response(json!(100)).await;
        assert_eq!(first_response["result"]["stopReason"], "cancelled", "{first_response}");

        // The old turn's tail arrives while the adapter still holds it for the
        // released turn, before the next prompt is written to the daemon.
        for event in [
            json!({"type":"text_delta","text":"old tail"}),
            json!({"type":"done","id":first["id"]}),
            json!({"type":"interrupted"}),
            json!({"type":"done","id":first["id"]}),
        ] {
            daemon.emit(event).await;
        }

        client.send(prompt(json!(101), "s1")).await;
        let second = daemon.recv_type("message").await;
        daemon.emit(json!({"type":"text_delta","text":"second turn"})).await;
        daemon.emit(json!({"type":"done","id":second["id"]})).await;
        let (before, second_response) = client.recv_response(json!(101)).await;
        assert_eq!(
            second_response["result"]["stopReason"], "end_turn",
            "the second prompt inherited the cancelled turn: {second_response}"
        );
        let texts: Vec<&str> = before
            .iter()
            .filter_map(|line| line["params"]["update"]["content"]["text"].as_str())
            .collect();
        assert_eq!(texts, ["second turn"], "the old turn's frames leaked: {before:?}");
        client.close_stdin().await;
    }

    #[tokio::test]
    async fn cancelled_v1_prompt_closes_all_open_tools_before_answering() {
        let mut client = start_client();
        client.initialize().await;
        let (_session, mut daemon) = attach_fake_session(&client, "s1").await;
        client.send(prompt(json!(102), "s1")).await;
        let _first = daemon.recv_type("message").await;

        for event in [
            json!({"type":"tool_start","id":"c0","name":"read"}),
            json!({"type":"tool_exec","id":"c0","name":"read"}),
            json!({"type":"tool_done","id":"c0","name":"read","output":"ok"}),
            json!({"type":"tool_start","id":"c1","name":"bash"}),
            json!({"type":"tool_exec","id":"c1","name":"bash"}),
            json!({"type":"tool_start","id":"c2","name":"bash"}),
            json!({"type":"tool_exec","id":"c2","name":"bash"}),
        ] {
            daemon.emit(event).await;
        }
        client
            .send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}))
            .await;
        daemon.recv_type("cancel").await;
        daemon
            .emit(json!({"type":"turn_stopped","reason":"interrupted",
                "message":"The turn was interrupted by a cancellation request."}))
            .await;

        let (before, response) = client.recv_response(json!(102)).await;
        assert_eq!(response["result"]["stopReason"], "cancelled", "{response}");

        let final_updates: Vec<(&str, &str, Option<&str>)> = before
            .iter()
            .filter_map(|line| {
                let update = &line["params"]["update"];
                if update["sessionUpdate"] != "tool_call_update" {
                    return None;
                }
                let status = update["status"].as_str()?;
                if !matches!(status, "completed" | "failed") {
                    return None;
                }
                Some((
                    update["toolCallId"].as_str()?,
                    status,
                    update["_meta"]["horon-agent"]["verdict"].as_str(),
                ))
            })
            .collect();
        assert_eq!(
            final_updates,
            vec![
                ("c0", "completed", None),
                ("c1", "failed", Some("interrupted")),
                ("c2", "failed", Some("interrupted")),
            ],
            "expected every open tool to close before stopReason=cancelled without duplicating c0: {before:?}"
        );
        client.close_stdin().await;
    }

    #[tokio::test]
    async fn peer_cancelled_and_retry_rollback_v1_prompt_closes_open_tools() {
        let mut client = start_client();
        client.initialize().await;
        let (_session, mut daemon) = attach_fake_session(&client, "s1").await;
        client.send(prompt(json!(103), "s1")).await;
        let first = daemon.recv_type("message").await;
        let prompt_id = first["id"].as_u64().expect("prompt id");

        for event in [
            json!({"type":"tool_start","id":"c_rollback","name":"bash"}),
            json!({"type":"retry_rollback","attempt":1,"max":3}),
            json!({"type":"tool_start","id":"c_peer","name":"bash"}),
            json!({"type":"tool_exec","id":"c_peer","name":"bash"}),
            json!({"type":"turn_stopped","reason":"interrupted","message":"peer cancelled"}),
            json!({"type":"done","id":prompt_id}),
        ] {
            daemon.emit(event).await;
        }

        let (before, response) = client.recv_response(json!(103)).await;
        assert_eq!(response["result"]["stopReason"], "cancelled", "{response}");

        let final_updates: Vec<(&str, &str, Option<&str>)> = before
            .iter()
            .filter_map(|line| {
                let update = &line["params"]["update"];
                if update["sessionUpdate"] != "tool_call_update" {
                    return None;
                }
                let status = update["status"].as_str()?;
                if !matches!(status, "completed" | "failed") {
                    return None;
                }
                Some((
                    update["toolCallId"].as_str()?,
                    status,
                    update["_meta"]["horon-agent"]["verdict"].as_str(),
                ))
            })
            .collect();
        assert_eq!(
            final_updates,
            vec![
                ("c_rollback", "failed", Some("interrupted")),
                ("c_peer", "failed", Some("interrupted")),
            ],
            "expected RetryRollback and peer-cancelled turn end to close open tools: {before:?}"
        );
        client.close_stdin().await;
    }

    fn request(id: Value, method: &str, params: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    }

    /// Answers the configuration requests a reload sends with the error a
    /// daemon that does not serve them yet returns.
    async fn refuse_config_requests(daemon: &mut FakeDaemon) -> Vec<Value> {
        let mut seen = Vec::new();
        for kind in ["configure_session_mcp", "set_session_approval_mode"] {
            let request = daemon.recv_type(kind).await;
            daemon
                .emit(json!({"type":"error","id":request["id"],"message":"This request is only served on an ACP bridge connection"}))
                .await;
            seen.push(request);
        }
        seen
    }

    #[tokio::test]
    async fn prompt_streams_turn_updates_before_true_stop_reason() {
        let mut client = start_client();
        client
            .send(
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1,
                "clientCapabilities":{"session":{"notices":{}}}}}),
            )
            .await;
        client.recv().await;
        let (session, mut daemon) = attach_fake_session(&client, "s1").await;
        *session.cwd.lock().await = Some(PathBuf::from("/work"));
        client.send(prompt(json!(3), "s1")).await;
        let message = daemon.recv_type("message").await;
        for event in [
            json!({"type":"reasoning_delta","text":"plan it"}),
            json!({"type":"plan_updated","entries":[{"content":"edit a.rs","priority":"high","status":"in_progress"}]}),
            json!({"type":"tool_start","id":"c1","name":"edit"}),
            json!({"type":"tool_input","delta":"{\"file_path\":\"a.rs\"}"}),
            json!({"type":"tool_exec","id":"c1","name":"edit"}),
            json!({"type":"tool_diff","id":"c1","diffs":[{"path":"/work/a.rs","old_text":"x","new_text":"y"}]}),
            json!({"type":"tool_done","id":"c1","name":"edit","output":"edited"}),
            json!({"type":"text_delta","text":"done"}),
            json!({"type":"turn_stopped","reason":"limit_reached","message":"Output limit","provider_stop_reason":"max_tokens"}),
            json!({"type":"done","id":message["id"]}),
        ] {
            daemon.emit(event).await;
        }
        let (before, response) = client.recv_response(json!(3)).await;
        assert_eq!(response["result"]["stopReason"], "max_tokens", "{response}");
        let updates: Vec<&Value> = before.iter().map(|line| &line["params"]["update"]).collect();
        let kinds: Vec<&str> = updates
            .iter()
            .map(|update| update["sessionUpdate"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "agent_thought_chunk",
                "plan",
                "tool_call",
                "tool_call_update",
                "tool_call_update",
                "tool_call_update",
                "tool_call_update",
                "agent_message_chunk",
                "notice",
            ],
            "{before:?}"
        );
        assert_eq!(updates[3]["locations"], json!([{"path": "/work/a.rs"}]));
        assert_eq!(updates[5]["content"][0]["type"], "diff");
        assert_eq!(updates[6]["status"], "completed");
        assert_eq!(updates[6]["content"][0]["type"], "diff");
        assert_eq!(updates[6]["content"][1]["content"]["text"], "edited");
        assert_ne!(updates[0]["messageId"], updates[7]["messageId"]);
        assert_eq!(updates[8]["severity"], "warning");
        daemon.emit(json!({"type":"text_delta","text":"stray"})).await;
        daemon.emit(json!({"type":"plan_updated","entries":[]})).await;
        let after = client.barrier("after-turn").await;
        assert!(after.is_empty(), "frames after the response: {after:?}");
        client.close_stdin().await;
    }

    pub(super) async fn attach_bridged_session(client: &Client, session_id: &str) -> (Arc<DaemonSession>, FakeDaemon) {
        let (session, daemon) = attach_fake_session(client, session_id).await;
        client.runtime.install_session_bridge(&session);
        (session, daemon)
    }

    pub(super) fn permission_requested(request_id: &str, tool_name: &str) -> Value {
        json!({"type":"tool_permission_requested","request_id":request_id,"tool_call_id":format!("call-{request_id}"),
            "tool_name":tool_name,"title":format!("{tool_name}: approval required"),"input":{"command":"echo hi"}})
    }

    fn selected(id: &Value, option_id: &str) -> Value {
        json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"selected","optionId":option_id}}})
    }

    /// The next frame must be a session/request_permission for `request_id`.
    pub(super) async fn expect_permission_request(client: &mut Client, request_id: &str, tool_name: &str) -> Value {
        let request = client.recv().await;
        assert_eq!(request["method"], "session/request_permission", "{request}");
        let params = &request["params"];
        assert_eq!(params["sessionId"], "s1");
        assert_eq!(params["toolCall"]["toolCallId"], format!("call-{request_id}"));
        assert_eq!(params["toolCall"]["kind"], tool_kind(tool_name));
        assert_eq!(params["toolCall"]["status"], "pending");
        assert_eq!(params["toolCall"]["rawInput"]["command"], "echo hi");
        let option_ids: Vec<&str> = params["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| option["optionId"].as_str().unwrap())
            .collect();
        assert_eq!(
            option_ids,
            [
                OPTION_ALLOW_ONCE,
                OPTION_ALLOW_ALWAYS,
                OPTION_REJECT_ONCE,
                OPTION_REJECT_ALWAYS
            ]
        );
        request["id"].clone()
    }

    pub(super) async fn expect_decision(daemon: &mut FakeDaemon, request_id: &str, decision: &str) {
        let answer = daemon.recv_type("permission_decision").await;
        assert_eq!(answer["request_id"], request_id, "{answer}");
        assert_eq!(answer["decision"], decision, "{answer}");
        daemon.emit(json!({"type":"ack","id":answer["id"]})).await;
    }

    #[tokio::test]
    async fn permission_always_remembered_for_session() {
        let mut client = start_client();
        client.initialize().await;
        let (session, mut daemon) = attach_bridged_session(&client, "s1").await;
        daemon.emit(permission_requested("p1", "bash")).await;
        let call = expect_permission_request(&mut client, "p1", "bash").await;
        client.send(selected(&call, OPTION_ALLOW_ALWAYS)).await;
        expect_decision(&mut daemon, "p1", "allow").await;

        daemon.emit(permission_requested("p2", "write")).await;
        let call = expect_permission_request(&mut client, "p2", "write").await;
        client.send(selected(&call, OPTION_REJECT_ALWAYS)).await;
        expect_decision(&mut daemon, "p2", "deny").await;

        daemon.emit(permission_requested("p3", "bash")).await;
        expect_decision(&mut daemon, "p3", "allow").await;
        daemon.emit(permission_requested("p4", "write")).await;
        expect_decision(&mut daemon, "p4", "deny").await;
        assert!(
            client.barrier("remembered").await.is_empty(),
            "a remembered answer never asks the client again"
        );

        daemon.emit(permission_requested("p5", "webfetch")).await;
        let call = expect_permission_request(&mut client, "p5", "webfetch").await;
        client.send(selected(&call, OPTION_ALLOW_ONCE)).await;
        expect_decision(&mut daemon, "p5", "allow").await;
        assert_eq!(session.permissions.remembered("webfetch"), None);

        let (_other, mut other_daemon) = attach_bridged_session(&client, "s2").await;
        other_daemon.emit(permission_requested("q1", "bash")).await;
        let request = client.recv().await;
        assert_eq!(request["method"], "session/request_permission");
        assert_eq!(
            request["params"]["sessionId"], "s2",
            "remembered answers are per session"
        );
        client.close_stdin().await;
    }

    #[tokio::test]
    async fn permission_unknown_option_denies() {
        let mut client = start_client();
        client.initialize().await;
        let (session, mut daemon) = attach_bridged_session(&client, "s1").await;
        let answers = [
            selected(&json!(null), "allow"),
            selected(&json!(null), "ALLOW-ONCE"),
            json!({"jsonrpc":"2.0","id":null,"result":{"outcome":"selected","optionId":OPTION_ALLOW_ONCE}}),
            json!({"jsonrpc":"2.0","id":null,"result":{}}),
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"client failed"}}),
        ];
        for (index, mut answer) in answers.into_iter().enumerate() {
            let request_id = format!("p{index}");
            daemon.emit(permission_requested(&request_id, "bash")).await;
            let call = expect_permission_request(&mut client, &request_id, "bash").await;
            answer["id"] = call;
            client.send(answer).await;
            expect_decision(&mut daemon, &request_id, "deny").await;
        }
        assert_eq!(session.permissions.remembered("bash"), None);
        client.close_stdin().await;
    }

    fn set_mode_request(id: Value, session_id: &str, mode_id: Value) -> Value {
        request(
            id,
            "session/set_mode",
            json!({"sessionId": session_id, "modeId": mode_id}),
        )
    }

    fn set_option(id: Value, params: Value) -> Value {
        request(id, "session/set_config_option", params)
    }

    #[tokio::test]
    async fn set_mode_maps_to_approval_override() {
        let mut client = start_client();
        client.initialize().await;
        let (session, mut daemon) = attach_bridged_session(&client, "s1").await;
        session.prompt_running.store(true, Ordering::SeqCst);
        for (index, (mode_id, approval)) in [
            ("ask-commands", json!("write")),
            ("auto", json!("off")),
            ("default", Value::Null),
        ]
        .into_iter()
        .enumerate()
        {
            let id = json!(10 + index);
            client.send(set_mode_request(id.clone(), "s1", json!(mode_id))).await;
            let applied = daemon.recv_type("set_session_approval_mode").await;
            assert_eq!(
                applied.get("mode").cloned().unwrap_or(Value::Null),
                approval,
                "{applied}"
            );
            daemon.emit(json!({"type":"ack","id":applied["id"]})).await;
            let (_, response) = client.recv_response(id).await;
            assert_eq!(response["result"], json!({}), "{response}");
            let mode_update = client.recv().await;
            assert_eq!(mode_update["params"]["update"]["sessionUpdate"], "current_mode_update");
            assert_eq!(mode_update["params"]["update"]["currentModeId"], mode_id);
            let options_update = client.recv().await;
            assert_eq!(
                options_update["params"]["update"]["sessionUpdate"],
                "config_option_update"
            );
            assert_eq!(
                options_update["params"]["update"]["configOptions"][0]["currentValue"],
                mode_id
            );
            assert_eq!(session.mode.lock().await.id(), mode_id);
        }

        client
            .send(set_option(
                json!(20),
                json!({"sessionId":"s1","configId":"mode","value":"auto"}),
            ))
            .await;
        let applied = daemon.recv_type("set_session_approval_mode").await;
        assert_eq!(applied["mode"], "off");
        daemon.emit(json!({"type":"ack","id":applied["id"]})).await;
        let (_, response) = client.recv_response(json!(20)).await;
        assert_eq!(response["result"]["configOptions"][0]["id"], "mode", "{response}");
        assert_eq!(response["result"]["configOptions"][0]["currentValue"], "auto");
        assert_eq!(
            client.recv().await["params"]["update"]["sessionUpdate"],
            "current_mode_update"
        );
        assert_eq!(
            client.recv().await["params"]["update"]["sessionUpdate"],
            "config_option_update"
        );

        client
            .send(set_mode_request(json!(21), "s1", json!("ask-commands")))
            .await;
        let refused = daemon.recv_type("set_session_approval_mode").await;
        daemon
            .emit(json!({"type":"error","id":refused["id"],"message":"approval mode refused"}))
            .await;
        let (_, response) = client.recv_response(json!(21)).await;
        assert_eq!(response["error"]["code"], JSONRPC_INTERNAL_ERROR, "{response}");
        assert_eq!(
            *session.mode.lock().await,
            AcpMode::Auto,
            "a refused switch keeps the mode"
        );
        client.close_stdin().await;
    }

    /// A turn as the daemon renders it: prompt, reasoning plus text, a read
    /// call and the answer after it.
    fn rich_history(id: &Value, session_id: &str) -> Value {
        let thought = format!("{}\n", crate::session::reasoning_line_markup("checking the file"));
        json!({"type":"history","id":id,"session_id":session_id,"provider_model":"gpt-5",
        "messages":[
            {"role":"user","content":"read a.rs"},
            {"role":"assistant","content": format!("{thought}I will read it."),"tool_calls":["read"]},
            {"role":"tool","content":"fn main() {}","tool_data":{"id":"call_1","name":"read","input":{"file_path":"a.rs"}}},
            {"role":"assistant","content":"done"}
        ]})
    }

    /// History updates only: the commands update a previous answer wrote is
    /// not part of a replay.
    fn update_kinds(lines: &[Value]) -> Vec<String> {
        lines
            .iter()
            .filter(|line| line["method"] == "session/update")
            .map(|line| line["params"]["update"]["sessionUpdate"].as_str().unwrap().to_string())
            .filter(|kind| kind != "available_commands_update")
            .collect()
    }

    #[tokio::test]
    async fn resume_does_not_replay() {
        let mut client = start_client();
        client.initialize().await;
        let (_session, mut daemon) = attach_fake_session(&client, "s1").await;
        let params = json!({"sessionId": "s1", "cwd": "/work", "mcpServers": []});
        client.send(request(json!(8), "session/resume", params.clone())).await;
        let get_history = daemon.recv_type("get_history").await;
        daemon.emit(rich_history(&get_history["id"], "s1")).await;
        refuse_config_requests(&mut daemon).await;
        let (before, response) = client.recv_response(json!(8)).await;
        assert!(response["result"].is_object(), "{response}");
        assert!(update_kinds(&before).is_empty(), "resume must not replay: {before:?}");

        // The same history does replay on load, all of it before the answer.
        client.send(request(json!(9), "session/load", params)).await;
        let get_history = daemon.recv_type("get_history").await;
        daemon.emit(rich_history(&get_history["id"], "s1")).await;
        refuse_config_requests(&mut daemon).await;
        let (before, response) = client.recv_response(json!(9)).await;
        assert!(response["result"].is_object(), "{response}");
        assert_eq!(
            update_kinds(&before),
            [
                "user_message_chunk",
                "agent_thought_chunk",
                "agent_message_chunk",
                "tool_call",
                "tool_call_update",
                "agent_message_chunk"
            ],
            "{before:?}"
        );
        let call = before
            .iter()
            .find(|line| line["params"]["update"]["sessionUpdate"] == "tool_call")
            .unwrap();
        assert_eq!(call["params"]["update"]["locations"], json!([{"path": "/work/a.rs"}]));
        client.close_stdin().await;
    }

    /// A daemon reload closes the connection of every open session. The next
    /// prompt attaches the stored session again instead of failing for good.
    #[tokio::test]
    async fn a_prompt_after_the_daemon_went_away_attaches_the_session_again() {
        let (connector, mut daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        client.initialize().await;
        let (session, daemon) = attach_fake_session(&client, "s1").await;
        session.remember_setup(&SessionSetup {
            cwd: PathBuf::from("/work"),
            additional_dirs: Vec::new(),
            mcp_servers: Vec::new(),
        });
        drop(daemon);
        within("the adapter to notice the daemon is gone", async {
            while !session.is_closed() {
                tokio::task::yield_now().await;
            }
        })
        .await;

        let params = json!({"sessionId": "s1", "prompt": [{"type": "text", "text": "again"}]});
        client.send(request(json!(5), "session/prompt", params)).await;
        let mut daemon = within("a new daemon connection", daemons.recv()).await.unwrap();
        let subscribe = daemon.recv_type("subscribe").await;
        assert_eq!(subscribe["target_session_id"], "s1");
        daemon
            .emit(json!({"type": "history", "id": 0, "session_id": "s1", "messages": [], "provider_model": "m0"}))
            .await;
        daemon.emit(json!({"type": "done", "id": subscribe["id"]})).await;
        let approval = daemon.recv_type("set_session_approval_mode").await;
        daemon.emit(json!({"type": "done", "id": approval["id"]})).await;
        assert_eq!(daemon.recv_type("message").await["content"], "again");
        client.close_stdin().await;
    }

    #[test]
    fn void_client_methods_normalize_null_result_while_data_methods_reject_it() {
        for method in ["fs/write_text_file", "terminal/kill", "terminal/release"] {
            assert_eq!(
                super::super::client_router::answer_for_daemon(method, Ok(Value::Null)),
                super::super::client_router::ClientAnswerWire::Result(json!({})),
                "{method} must accept JSON null as an empty object"
            );
        }
        for method in ["fs/read_text_file", "terminal/create", "terminal/output"] {
            assert!(
                matches!(
                    super::super::client_router::answer_for_daemon(method, Ok(Value::Null)),
                    super::super::client_router::ClientAnswerWire::Error(_)
                ),
                "{method} must reject JSON null"
            );
        }
    }
}
