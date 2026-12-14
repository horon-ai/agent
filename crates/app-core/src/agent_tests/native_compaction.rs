use super::*;

#[derive(Clone)]
struct NativeCompactionStreamProvider(String);

#[async_trait]
impl Provider for NativeCompactionStreamProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let (tx, rx) = tokio_mpsc::channel::<Result<StreamEvent>>(4);
        let encrypted_content = self.0.clone();
        tokio::spawn(async move {
            // Response usage is deliberately far below the provider-reported
            // pre-compaction size so a regression that relabels usage as
            // `pre_tokens` is caught (#1178).
            let _ = tx
                .send(Ok(StreamEvent::TokenUsage {
                    input_tokens: Some(24_000),
                    output_tokens: Some(10),
                    cache_read_input_tokens: None,
                    cache_creation_input_tokens: None,
                }))
                .await;
            let _ = tx
                .send(Ok(StreamEvent::Compaction {
                    trigger: "openai_native".to_string(),
                    pre_tokens: Some(80_000),
                    openai_encrypted_content: Some(encrypted_content),
                }))
                .await;
            let _ = tx
                .send(Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                }))
                .await;
        });
        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    fn name(&self) -> &str {
        "openai"
    }

    fn supports_compaction(&self) -> bool {
        true
    }

    fn uses_horon_agent_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

pub(super) async fn agent_with_history(encrypted_content: &str) -> Agent {
    let provider: Arc<dyn Provider> = Arc::new(NativeCompactionStreamProvider(encrypted_content.into()));
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    agent.session.provider_key = Some("openai".into());
    agent.session.model = Some(agent.provider.model());
    agent.session.route_api_method = Some("openai-api".into());
    agent.add_message(Role::User, Message::user("earlier request").content);
    agent.add_message(Role::Assistant, Message::assistant_text("earlier reply").content);
    agent
}

#[tokio::test]
async fn non_streaming_turn_retains_request_and_tool_group_across_resume() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let mut agent = agent_with_history("enc_tool").await;
    let call = agent.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "call1".into(),
            name: "todo".into(),
            input: serde_json::json!({}),
            thought_signature: None,
        }],
    );
    // The user interrupted a pending call. Its result must stay paired on resume.
    agent.add_message(Role::User, Message::user("keep going").content);
    let mut result = Message::tool_result("call1", "done", false).content;
    result.push(ContentBlock::Image {
        media_type: "image/png".into(),
        data: "AAAA".into(),
    });
    agent.add_message(Role::User, result);
    agent.run_turn(false).await.unwrap();
    let resumed = Session::load(agent.session_id()).unwrap();
    let tail = resumed.active_context();
    assert_eq!(tail[0].id, call);
    assert_eq!(tail[1].content_preview(), "keep going");
    assert!(matches!(&tail[2].content[0], ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == "call1"));
}

#[tokio::test]
async fn audio_request_survives_hidden_context_and_a_second_boundary() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let mut agent = agent_with_history("enc_audio").await;
    agent.add_message(Role::User, Message::user("first request").content);
    agent.run_turn(false).await.unwrap();
    let first = Session::load(agent.session_id()).unwrap();
    assert_eq!(first.active_context()[0].content_preview(), "first request");
    let audio = agent.add_message(
        Role::User,
        vec![ContentBlock::Audio {
            format: "wav".into(),
            data: "AAAA".into(),
        }],
    );
    agent.add_message_with_display_role(
        Role::User,
        Message::user("hidden notice").content,
        Some(StoredDisplayRole::System),
    );
    agent.run_turn(false).await.unwrap();
    let resumed = Session::load(agent.session_id()).unwrap();
    assert!(resumed.active_history_offset() > first.active_history_offset());
    assert_eq!(resumed.active_context()[0].id, audio);
}

#[tokio::test]
async fn oversized_window_emits_no_compaction_notice() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let oversized = "x".repeat(crate::provider::openai_request::OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS + 1);
    let mut agent = agent_with_history(&oversized).await;
    agent.add_message(Role::User, Message::user("still active").content);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(tx).await.unwrap();
    while let Ok(event) = rx.try_recv() {
        assert!(!matches!(event, ServerEvent::Compaction { .. }));
    }
    assert_eq!(agent.session.active_history_offset(), 0);
}

#[tokio::test]
async fn missing_route_keeps_history_and_emits_no_compaction_notice() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let mut agent = agent_with_history("enc_unbound").await;
    agent.session.route_api_method = None;
    agent.add_message(Role::User, Message::user("keep the originals").content);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(tx).await.unwrap();
    while let Ok(event) = rx.try_recv() {
        assert!(!matches!(event, ServerEvent::Compaction { .. }));
    }
    assert!(agent.session.compaction.is_none());
    assert_eq!(agent.session.active_history_offset(), 0);
}
