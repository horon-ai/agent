
#[tokio::test]
async fn communicate_spawn_reports_completion_back_to_spawner() {
    let _env_lock = crate::storage::lock_test_env();
    let runtime_dir = tempfile::TempDir::new().expect("runtime tempdir");
    let repo_dir = std::env::current_dir().expect("repo cwd");
    let socket_path = runtime_dir.path().join("horon-agent.sock");
    let _runtime = EnvGuard::set("HORON_AGENT_RUNTIME_DIR", runtime_dir.path());
    // Keep the developer's real config (agents.swarm_model, providers) out of spawns.
    let _home = EnvGuard::set("HORON_HOME", runtime_dir.path());
    let _socket = EnvGuard::set("HORON_AGENT_SOCKET", &socket_path);
    let _debug = EnvGuard::set("HORON_AGENT_DEBUG_CONTROL", "1");

    let provider: Arc<dyn Provider> = Arc::new(DelayedTestProvider {
        delay: Duration::from_millis(100),
    });
    let server = Arc::new(Server::new(provider));
    let mut server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move { server.run().await })
    };

    let socket_path = runtime_dir.path().join("horon-agent.sock");
    wait_for_server_socket(&socket_path, &mut server_task)
        .await
        .expect("server socket should be ready");

    let mut watcher = RawClient::connect(&socket_path).await.expect("watcher should connect");
    watcher.subscribe(&repo_dir).await.expect("watcher subscribe");

    let watcher_session = watcher.session_id().await.expect("watcher session id");
    let tool = CommunicateTool::new();
    let ctx = test_ctx(&watcher_session, &repo_dir);

    let spawn_output = tool
        .execute(
            json!({
                "action": "spawn",
                "label": "report-back worker",
                "prompt": "Reply with exactly AUTH_TEST_OK and nothing else."
            }),
            ctx,
        )
        .await
        .expect("spawn with prompt should succeed");
    let spawned_session = spawn_output
        .output
        .strip_prefix("Spawned new agent: ")
        .expect("spawn output should include session id")
        .trim()
        .to_string();

    watcher
        .read_until(Duration::from_secs(15), |event| {
            matches!(
                event,
                ServerEvent::Notification {
                    from_session,
                    notification_type: crate::protocol::NotificationType::Message {
                        scope: Some(scope),
                        tldr: None,
                    },
                    message,
                    ..
                } if from_session == &spawned_session
                    && scope == "swarm"
                    && message.contains("finished their work and is ready for more")
            )
        })
        .await
        .expect("spawner should receive completion report-back notification");

    server_task.abort();
}

#[tokio::test]
async fn communicate_spawn_many_starts_three_children_in_input_order() {
    let _env_lock = crate::storage::lock_test_env();
    let runtime_dir = tempfile::TempDir::new().expect("runtime tempdir");
    let repo_dir = std::env::current_dir().expect("repo cwd");
    let socket_path = runtime_dir.path().join("horon-agent.sock");
    let _runtime = EnvGuard::set("HORON_AGENT_RUNTIME_DIR", runtime_dir.path());
    let _home = EnvGuard::set("HORON_HOME", runtime_dir.path());
    let _socket = EnvGuard::set("HORON_AGENT_SOCKET", &socket_path);
    let _debug = EnvGuard::set("HORON_AGENT_DEBUG_CONTROL", "1");

    let provider: Arc<dyn Provider> = Arc::new(DelayedTestProvider {
        delay: Duration::from_millis(50),
    });
    let server = Arc::new(Server::new(provider));
    let mut server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move { server.run().await })
    };
    let socket_path = runtime_dir.path().join("horon-agent.sock");
    wait_for_server_socket(&socket_path, &mut server_task)
        .await
        .expect("server socket should be ready");

    let mut watcher = RawClient::connect(&socket_path).await.expect("watcher should connect");
    watcher.subscribe(&repo_dir).await.expect("watcher subscribe");
    let watcher_session = watcher.session_id().await.expect("watcher session id");

    let tool = CommunicateTool::new();
    let ctx = test_ctx(&watcher_session, &repo_dir);
    let output = tool
        .execute(
            json!({
                "action": "spawn_many",
                "context": "You are one of three workers on the same repository.",
                "tasks": [
                    {"label": "first", "prompt": "Reply with FIRST."},
                    {"label": "second", "prompt": "Reply with SECOND."},
                    {"label": "third", "prompt": "Reply with THIRD."}
                ]
            }),
            ctx,
        )
        .await
        .expect("spawn_many with three valid tasks should succeed");

    assert!(
        output.output.starts_with("Spawned 3 of 3 agent(s):"),
        "unexpected spawn_many output: {}",
        output.output
    );
    let ids: Vec<&str> = output
        .output
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(|line| line.rsplit_once(": ").expect("label: id").1)
        .collect();
    assert_eq!(ids.len(), 3, "one entry per task: {}", output.output);
    assert!(
        ids.iter().all(|id| !id.is_empty()),
        "every task should report a session id: {ids:?}"
    );
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 3, "each child needs its own session: {ids:?}");
    let labels: Vec<&str> = output
        .output
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(|line| line.split_once(':').expect("label: id").0)
        .collect();
    assert_eq!(labels, ["first", "second", "third"], "input order is preserved");

    server_task.abort();
}
