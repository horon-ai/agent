use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Default)]
struct TaskProvider {
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    child_requests: Arc<AtomicUsize>,
}

#[async_trait]
impl Provider for TaskProvider {
    fn name(&self) -> &str {
        "task-test"
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
    fn supports_compaction(&self) -> bool {
        false
    }

    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        _: Option<&str>,
    ) -> Result<EventStream> {
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        let result = messages
            .iter()
            .flat_map(|message| &message.content)
            .find_map(|block| match block {
                ContentBlock::ToolResult { content, .. } => Some(content),
                _ => None,
            });
        let text = if names.contains(&"task") {
            if let Some(result) = result {
                assert!(result.contains("isolated-child-answer"), "{result}");
                "parent-received-answer".to_string()
            } else {
                let mut events = shared_tool_use(
                    "call-delegate",
                    "task",
                    &json!({
                        "intent":"Inspect project", "context":"shared-sentinel",
                        "tasks":[{"agent":"scout", "task":"Read the project", "tools":["read", "write", "task", "ls"]}]
                    }),
                );
                events.push(shared_round_end());
                return Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))));
            }
        } else {
            if messages.iter().any(|message| {
                message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Text { text, .. } if text == "Read the project"))
            }) {
                assert!(system.contains("shared-sentinel"));
            }
            self.child_requests.fetch_add(1, Ordering::SeqCst);
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            tokio::task::yield_now().await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            format!("isolated-child-answer: {}", names.join(","))
        };
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamEvent::TextDelta(text)),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            }),
        ])))
    }
}

async fn parent(provider: Arc<TaskProvider>) -> Agent {
    let registry = Registry::new(provider.clone()).await;
    let allowed = ["task", "read", "write", "agentgrep"]
        .into_iter()
        .map(str::to_string)
        .collect();
    Agent::new_with_session(provider, registry, Session::create(None, None), Some(allowed))
}

#[tokio::test]
async fn task_native_call_returns_the_child_answer_to_the_model() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, None);
    let provider = Arc::new(TaskProvider::default());
    let mut agent = parent(provider.clone()).await;
    assert_eq!(
        agent.run_once_capture("Investigate").await.unwrap(),
        "parent-received-answer"
    );
    assert_eq!(provider.child_requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn task_batch_checks_every_role_before_launch_and_enforces_parent_and_role_limits() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, Some("[agents]\ntask_max_concurrency = 1\n"));
    let provider = Arc::new(TaskProvider::default());
    let agent = parent(provider.clone()).await;
    let bad = json!({"tasks":[{"task":"one"},{"agent":"../outside", "task":"two"}]});
    assert!(
        agent
            .execute_tool("task", bad)
            .await
            .unwrap_err()
            .to_string()
            .contains("Invalid agent")
    );
    assert_eq!(provider.child_requests.load(Ordering::SeqCst), 0);
    let response = agent
        .execute_tool(
            "task",
            json!({"tasks":[
                {"agent":"scout", "task":"inspect", "tools":["read", "ls", "write", "task"]},
                {"task":"edit", "tools":["write", "task", "bash"]}
            ]}),
        )
        .await
        .unwrap();
    let rows = &response.metadata.unwrap()["tasks"];
    assert_eq!(rows[0]["result"], "isolated-child-answer: read");
    assert_eq!(rows[1]["result"], "isolated-child-answer: write");
    assert_ne!(rows[0]["session_id"], rows[1]["session_id"]);
    assert_eq!(provider.peak.load(Ordering::SeqCst), 1);
    let child = rows[0]["session_id"].as_str().unwrap();
    assert_eq!(
        crate::agent_result_cache::read(child, agent.session_id()).unwrap(),
        "isolated-child-answer: read"
    );
    assert!(crate::agent_result_cache::read(child, "unrelated").is_err());
}

#[tokio::test]
async fn task_session_returns_job_ids_and_owned_results_before_parent_continues() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, None);
    let provider = Arc::new(TaskProvider::default());
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    agent.set_persistent_runtime(true);
    agent.handle_memory_command(&["off".into()]).await.unwrap();
    let result = agent
        .execute_tool(
            "task",
            json!({"tasks":[{"name":"One", "task":"read a file", "tools":["read"]}]}),
        )
        .await
        .unwrap();
    let receipt = &result.metadata.unwrap()["tasks"][0];
    assert_eq!(receipt["status"], "started");
    let job = receipt["task_id"].as_str().unwrap();
    let completed = agent
        .execute_tool(
            "wait",
            json!({"action":"wait", "task_id":job, "return_on_progress":false, "max_wait_seconds":5}),
        )
        .await
        .unwrap();
    assert!(
        completed.output.contains("isolated-child-answer: read"),
        "{}",
        completed.output
    );
    let mut other = parent(Arc::new(TaskProvider::default())).await;
    other.allow_tool("wait");
    assert!(
        other
            .execute_tool("wait", json!({"action":"output","task_id":job}))
            .await
            .unwrap_err()
            .to_string()
            .contains("Task not found")
    );
}

#[tokio::test]
async fn task_irc_requires_switch_parent_and_assignment_permission() {
    let _guard = crate::storage::lock_test_env();
    for (switch, parent_allows, requested) in [(false, true, true), (true, false, true), (true, true, false)] {
        let _env = ProfileEnv::new(CORE_TOOL_PROFILE, Some(&format!("[tools]\nirc = {switch}\n")));
        let provider = Arc::new(TaskProvider::default());
        let registry = Registry::new(provider.clone()).await;
        let mut allowed = std::collections::HashSet::from(["task".to_string(), "read".to_string()]);
        if parent_allows {
            allowed.insert("irc".to_string());
        }
        let parent = Agent::new_with_session(provider, registry, Session::create(None, None), Some(allowed));
        let tools = if requested { vec!["read", "irc"] } else { vec!["read"] };
        let result = parent
            .execute_tool(
                "task",
                json!({"blocking":true, "tasks":[{"task":"inspect", "tools":tools}]}),
            )
            .await
            .unwrap()
            .metadata
            .unwrap();
        let child = &result["tasks"][0];
        assert_eq!(child["result"], "isolated-child-answer: read");
        assert!(child["handle"].is_null(), "{child}");
    }
}

#[tokio::test]
async fn task_disabled_cannot_be_launched_by_alias() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, Some("[tools]\ndisabled = ['task']\n"));
    let provider = Arc::new(TaskProvider::default());
    let registry = Registry::new(provider.clone()).await;
    let agent = Agent::new(provider.clone(), registry);
    assert!(!agent.tool_names().await.iter().any(|name| name == "task"));
    assert!(
        agent
            .execute_tool("subagent", json!({"tasks":[{"task":"inspect"}]}))
            .await
            .is_err()
    );
    assert_eq!(provider.child_requests.load(Ordering::SeqCst), 0);
}
