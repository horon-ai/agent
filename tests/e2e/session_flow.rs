use crate::test_support::*;

#[tokio::test]
async fn resume_session_restores_persisted_compaction_for_provider_context() -> Result<()> {
    let _env = setup_test_env()?;
    let runtime_dir = short_runtime_dir(format!(
        "horon-agent-compaction-resume-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&runtime_dir)?;
    let socket_path = runtime_dir.join("horon-agent.sock");
    let debug_socket_path = runtime_dir.join("horon-agent-debug.sock");

    let provider = CapturingCompactionProvider::new();
    let captured_messages = provider.captured_messages();
    let provider: Arc<dyn Provider> = Arc::new(provider);
    let server_instance = server::Server::new_with_paths(provider, socket_path.clone(), debug_socket_path.clone());
    let server_handle = tokio::spawn(async move { server_instance.run().await });

    let result = async {
        let mut session = Session::create_with_id(
            "session_resume_compaction_restore_test".to_string(),
            None,
            Some("resume compaction restore test".to_string()),
        );
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "older user turn".to_string(),
                cache_control: None,
            }],
        );
        session.add_message(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: "older assistant turn".to_string(),
                cache_control: None,
            }],
        );
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "recent preserved turn".to_string(),
                cache_control: None,
            }],
        );
        session.compaction = Some(StoredCompactionState {
            summary_text: "Worked on Gemini OAuth reload fixes.".to_string(),
            openai_encrypted_content: None,
            native_window: Vec::new(),
            native_route: None,
            covers_up_to_turn: 2,
            original_turn_count: 2,
            compacted_count: 2,
            structured: None,
        });
        session.save()?;

        wait_for_server_ready(&socket_path, &debug_socket_path).await?;
        let mut client = server::Client::connect_with_path(socket_path.clone()).await?;

        let subscribe_id = client.subscribe().await?;
        let _ = collect_until_done_unix(&mut client, subscribe_id).await?;

        let resume_id = client.resume_session(&session.id).await?;
        let _ = collect_until_history_unix(&mut client, resume_id).await?;

        let message_id = client.send_message("continue from the restored session").await?;
        let mut seen_events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let event = timeout(Duration::from_secs(1), client.read_event()).await??;
            let is_done = matches!(event, ServerEvent::Done { id } if id == message_id);
            let is_error = matches!(event, ServerEvent::Error { id, .. } if id == message_id);
            seen_events.push(format!("{event:?}"));
            if is_done {
                break;
            }
            if is_error {
                anyhow::bail!(
                    "message request failed while validating compaction restore: {}",
                    seen_events.join(" | ")
                );
            }
        }

        let captured = captured_messages.lock().unwrap();
        assert_eq!(captured.len(), 1, "expected exactly one provider completion call");
        let provider_messages = &captured[0];
        assert!(
            provider_messages.len() >= 3,
            "expected summary + preserved tail + new user message"
        );

        let summary_text = flatten_text_blocks(&provider_messages[0]);
        assert!(summary_text.contains("Previous Conversation Summary"));
        assert!(summary_text.contains("Gemini OAuth reload fixes"));

        let joined = provider_messages
            .iter()
            .map(flatten_text_blocks)
            .collect::<Vec<_>>()
            .join("\n---\n");
        assert!(joined.contains("recent preserved turn"));
        assert!(joined.contains("continue from the restored session"));
        assert!(!joined.contains("older user turn"));
        assert!(!joined.contains("older assistant turn"));

        // The same session exists as originals in the event log, and the store
        // carries no SQLite database: the session survives on the event log
        // alone, so a restart can replay it.
        let home = std::env::var("HORON_HOME").expect("HORON_HOME");
        let store_dir = std::path::Path::new(&home).join("sessions");
        let log = store_dir
            .join("session_resume_compaction_restore_test")
            .join("events.jsonl");
        assert!(
            log.is_file(),
            "the session history lives in the event log: {}",
            log.display()
        );
        let sqlite: Vec<String> = std::fs::read_dir(&store_dir)
            .expect("read the session store")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains("sqlite"))
            .collect();
        assert!(
            sqlite.is_empty(),
            "the session store holds no SQLite database: {sqlite:?}"
        );
        let paths = horon_agent::session::event_store_api::SessionPaths::new(store_dir.clone());
        let session_id =
            horon_agent::session::event_store_api::SessionId::parse(
                "session_resume_compaction_restore_test",
            )
            .expect("session id");
        let graph = horon_agent::session::event_store_api::EventGraph::open(&paths, &session_id)
            .expect("open the graph");
        let projection = graph.replay(None).expect("replay the originals");
        let kinds: Vec<String> = projection
            .messages()
            .iter()
            .map(|message| serde_json::to_string(&message.message).expect("message json"))
            .collect();
        assert!(
            kinds.iter().any(|row| row.contains("recent preserved turn")),
            "the preserved turn is durable: {kinds:?}"
        );
        assert!(
            projection.compaction().is_none(),
            "a session seeded through Session::save restores its compaction from the session record, not a Compacted event"
        );
        assert!(
            graph
                .heads()
                .iter()
                .all(|head| graph.replay(Some(head)).is_ok()),
            "every retained head of the persisted session replays cleanly"
        );

        Ok::<_, anyhow::Error>(())
    }
    .await;

    abort_server_and_cleanup(&server_handle, &socket_path, &debug_socket_path);
    result
}
