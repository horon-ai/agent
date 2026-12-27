use super::*;

struct AnswerProvider;

#[async_trait]
impl Provider for AnswerProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        Ok(Box::pin(stream::iter(vec![
            Ok(StreamEvent::TextDelta("ok".into())),
            Ok(StreamEvent::MessageEnd { stop_reason: None }),
        ])))
    }
    fn name(&self) -> &str {
        "answer"
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

/// A connection that attached a session answers `delete_session` like a fresh
/// one: refused while attached, done after it detached, and nothing it does on
/// the way out writes the transcript back.
#[tokio::test]
async fn an_attached_connection_answers_a_session_delete() {
    use serde_json::json;
    let _lock = crate::storage::lock_test_env();
    let home = IsolatedReloadRecoveryEnv::new();
    let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
    let (swarm_event_tx, _) = broadcast::channel(8);
    let (global_event_tx, _) = broadcast::channel(8);
    let server_task = tokio::spawn(handle_client(
        server_stream,
        Arc::new(RwLock::new(HashMap::new())),
        global_event_tx,
        Arc::new(AnswerProvider),
        Arc::new(RwLock::new(false)),
        Arc::new(RwLock::new(String::new())),
        Arc::new(RwLock::new(0usize)),
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(HashMap::new())),
        FileTouchService::new(),
        Arc::new(RwLock::new(std::collections::VecDeque::new())),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        swarm_event_tx,
        "horon-agent-test".to_string(),
        "🧪".to_string(),
        Arc::new(crate::mcp::SharedMcpPool::from_default_config()),
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(HashMap::new())),
        AwaitMembersRuntime::default(),
        SwarmMutationRuntime::default(),
        Duration::ZERO,
    ));
    let (reader, mut writer) = client_stream.into_split();
    let mut reader = BufReader::new(reader);

    /// Send one request and return the event that ends it.
    async fn ask(
        writer: &mut crate::transport::WriteHalf,
        reader: &mut BufReader<crate::transport::ReadHalf>,
        request: serde_json::Value,
    ) -> ServerEvent {
        let sent = request["id"].as_u64().expect("request id");
        writer.write_all(format!("{request}\n").as_bytes()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let mut line = String::new();
                assert!(
                    reader.read_line(&mut line).await.unwrap() > 0,
                    "the connection closed on {request}"
                );
                match serde_json::from_str::<ServerEvent>(&line).unwrap() {
                    event @ (ServerEvent::Done { id }
                    | ServerEvent::State { id, .. }
                    | ServerEvent::Error { id, .. })
                        if id == sent =>
                    {
                        return event;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no answer to {request}"))
    }

    ask(
        &mut writer,
        &mut reader,
        json!({"type":"subscribe","id":1,"working_dir":home._home.path()}),
    )
    .await;
    ask(
        &mut writer,
        &mut reader,
        json!({"type":"message","id":2,"content":"hello"}),
    )
    .await;
    let ServerEvent::State { session_id, .. } = ask(&mut writer, &mut reader, json!({"type":"state","id":3})).await
    else {
        panic!("expected the session state")
    };
    let transcript = home
        ._home
        .path()
        .join("sessions")
        .join(&session_id)
        .join("events.jsonl");
    assert!(transcript.exists(), "the turn stored a transcript");

    let delete = |id: u64| json!({"type":"delete_session","id":id,"session_id":session_id,"confirm":true});
    let ServerEvent::Error { message, .. } = ask(&mut writer, &mut reader, delete(4)).await else {
        panic!("a session with a client attached must not be deleted")
    };
    assert!(message.contains("session is open"), "{message}");

    ask(&mut writer, &mut reader, json!({"type":"prepare_disconnect","id":5})).await;
    let deleted = ask(&mut writer, &mut reader, delete(6)).await;
    assert!(matches!(deleted, ServerEvent::Done { .. }), "{deleted:?}");
    assert!(!transcript.exists(), "the delete removed the transcript");

    drop(writer);
    drop(reader);
    tokio::time::timeout(Duration::from_secs(5), server_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!transcript.exists(), "closing the connection must not write it back");
}
