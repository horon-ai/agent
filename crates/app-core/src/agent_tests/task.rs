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

/// One child request as the provider received it.
#[derive(Debug, Clone)]
struct Seen {
    text: String,
    system: String,
}

/// A provider whose forks keep their own model and effort, like a real one, and
/// record every child request they send.
#[derive(Clone)]
struct RoleProvider {
    model: Arc<std::sync::Mutex<String>>,
    effort: Arc<std::sync::Mutex<Option<String>>>,
    seen: Arc<std::sync::Mutex<Vec<Seen>>>,
}

impl RoleProvider {
    fn new() -> Self {
        Self {
            model: Arc::new(std::sync::Mutex::new("parent-model".into())),
            effort: Arc::new(std::sync::Mutex::new(Some("medium".into()))),
            seen: Arc::default(),
        }
    }

    fn seen(&self, task: &str) -> Seen {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .find(|seen| seen.text.contains(task))
            .cloned()
            .unwrap_or_else(|| panic!("no child request for {task}"))
    }
}

#[async_trait]
impl Provider for RoleProvider {
    fn name(&self) -> &str {
        "role-test"
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            model: Arc::new(std::sync::Mutex::new(self.model())),
            effort: Arc::new(std::sync::Mutex::new(self.reasoning_effort())),
            seen: self.seen.clone(),
        })
    }
    fn supports_compaction(&self) -> bool {
        false
    }
    fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }
    fn set_model(&self, model: &str) -> Result<()> {
        anyhow::ensure!(model != "missing-model", "unknown model {model}");
        *self.model.lock().unwrap() = model.to_string();
        Ok(())
    }
    fn reasoning_effort(&self) -> Option<String> {
        self.effort.lock().unwrap().clone()
    }
    fn set_reasoning_effort(&self, effort: &str) -> Result<()> {
        *self.effort.lock().unwrap() = Some(effort.to_string());
        Ok(())
    }
    fn available_efforts(&self) -> Vec<&'static str> {
        vec!["low", "medium", "high"]
    }
    fn available_models_for_switching(&self) -> Vec<String> {
        vec!["parent-model".into(), "plan-model".into()]
    }

    async fn complete(
        &self,
        messages: &[Message],
        _: &[ToolDefinition],
        system: &str,
        _: Option<&str>,
    ) -> Result<EventStream> {
        let text = messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.seen.lock().unwrap().push(Seen {
            text,
            system: system.to_string(),
        });
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamEvent::TextDelta("child-done".into())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            }),
        ])))
    }
}

async fn role_parent(provider: Arc<RoleProvider>) -> Agent {
    let registry = Registry::new(provider.clone()).await;
    Agent::new(provider, registry)
}

async fn run_tasks(agent: &Agent, tasks: serde_json::Value) -> Vec<serde_json::Value> {
    let output = agent
        .execute_tool("task", json!({"blocking": true, "tasks": tasks}))
        .await
        .unwrap();
    output.metadata.unwrap()["tasks"].as_array().unwrap().clone()
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn task_subagents_follow_the_model_preset_until_it_is_turned_off() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(
        CORE_TOOL_PROFILE,
        Some(
            r#"
[model_presets.focus.subagents.all]
effort = "low"
[model_presets.focus.subagents.plan]
model = "plan-model"
effort = "high"
[subagents.worker]
model = "setting-model"
effort = "medium"
"#,
        ),
    );
    let provider = Arc::new(RoleProvider::new());
    let mut agent = role_parent(provider).await;
    agent.apply_named_model_preset("focus", false).unwrap();
    let tasks = json!([{"agent": "plan", "task": "job-plan"}, {"agent": "worker", "task": "job-worker"}]);

    let rows = run_tasks(&agent, tasks.clone()).await;
    assert_eq!(
        (&rows[0]["model"], &rows[0]["effort"]),
        (&json!("plan-model"), &json!("high"))
    );
    // `all` outranks the worker's table for effort; it names no model.
    assert_eq!(
        (&rows[1]["model"], &rows[1]["effort"]),
        (&json!("setting-model"), &json!("low"))
    );

    agent.clear_model_preset().unwrap();
    let rows = run_tasks(&agent, tasks).await;
    assert_eq!(rows[0]["model"], "parent-model");
    assert_eq!(
        (&rows[1]["model"], &rows[1]["effort"]),
        (&json!("setting-model"), &json!("medium"))
    );
}

const DEFAULT_ROLE_LINE: &str = "You are a general-purpose subagent.";

/// Holds `HORON_AGENT_WORKSPACE_TRUST` at `deny` and restores it afterwards.
struct UntrustedWorkspace(Option<std::ffi::OsString>);

impl UntrustedWorkspace {
    fn new() -> Self {
        let previous = std::env::var_os("HORON_AGENT_WORKSPACE_TRUST");
        crate::env::set_var("HORON_AGENT_WORKSPACE_TRUST", "deny");
        Self(previous)
    }
}

impl Drop for UntrustedWorkspace {
    fn drop(&mut self) {
        match self.0.take() {
            Some(previous) => crate::env::set_var("HORON_AGENT_WORKSPACE_TRUST", previous),
            None => crate::env::remove_var("HORON_AGENT_WORKSPACE_TRUST"),
        }
    }
}

#[tokio::test]
async fn task_unknown_or_unnamed_roles_run_as_the_default_and_ignore_an_untrusted_project() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, None);
    let _trust = UntrustedWorkspace::new();
    let project = tempfile::tempdir().unwrap();
    let definitions = project.path().join(".horon/agents");
    std::fs::create_dir_all(&definitions).unwrap();
    std::fs::write(
        definitions.join("default.md"),
        "---\nname: default\ndescription: Project default\n---\n\nPROJECT DEFAULT ROLE\n",
    )
    .unwrap();
    let provider = Arc::new(RoleProvider::new());
    let mut agent = role_parent(provider.clone()).await;
    agent.set_working_dir(&project.path().to_string_lossy());

    let rows = run_tasks(
        &agent,
        json!([
            {"agent": "nope", "task": "job-nope"},
            {"agent": "task", "task": "job-alias"},
            {"task": "job-plain"},
            {"agent": "default", "task": "job-explicit"}
        ]),
    )
    .await;
    assert_eq!(rows[0]["agent"], "default");
    assert_eq!(rows[0]["requested_agent"], "nope");
    assert_eq!(rows[1]["agent"], "default");
    assert!(rows[1].get("requested_agent").is_none(), "{}", rows[1]);
    for task in ["job-nope", "job-alias", "job-plain", "job-explicit"] {
        let system = provider.seen(task).system;
        assert!(system.contains(DEFAULT_ROLE_LINE), "{task}");
        assert!(!system.contains("PROJECT DEFAULT ROLE"), "{task}");
    }
}
