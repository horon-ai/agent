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

/// One child request as the provider received it.
#[derive(Debug, Clone)]
struct Seen {
    text: String,
    model: String,
    effort: Option<String>,
    system: String,
    tools: Vec<String>,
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

    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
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
            model: self.model(),
            effort: self.reasoning_effort(),
            system: system.to_string(),
            tools: tools.iter().map(|tool| tool.name.clone()).collect(),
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

const DEFAULT_ROLE_LINE: &str = "You are a general-purpose subagent.";

#[tokio::test]
async fn task_children_run_on_the_model_and_effort_their_role_asks_for() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(
        CORE_TOOL_PROFILE,
        Some(
            "[subagents.worker]\nmodel = \"worker-model\"\neffort = \"high\"\n\n\
             [subagents.tiny]\neffort = \"low\"\n\n[subagents.plan]\neffort = \"xhigh\"\n",
        ),
    );
    let provider = Arc::new(RoleProvider::new());
    let agent = role_parent(provider.clone()).await;
    let rows = run_tasks(
        &agent,
        json!([
            {"agent": "worker", "task": "job-worker"},
            {"agent": "tiny", "task": "job-tiny"},
            {"task": "job-default"},
            {"agent": "plan", "task": "job-plan"}
        ]),
    )
    .await;

    let observed = |task: &str| {
        let seen = provider.seen(task);
        (seen.model, seen.effort)
    };
    assert_eq!(observed("job-worker"), ("worker-model".into(), Some("high".into())));
    assert_eq!(observed("job-tiny"), ("parent-model".into(), Some("low".into())));
    assert_eq!(observed("job-default"), ("parent-model".into(), Some("medium".into())));
    assert_eq!(
        observed("job-plan"),
        ("parent-model".into(), Some("high".into())),
        "xhigh moves to the strongest level the model offers"
    );
    assert!(provider.seen("job-default").system.contains(DEFAULT_ROLE_LINE));

    assert_eq!(rows[0]["agent"], "worker");
    assert_eq!(rows[0]["model"], "worker-model");
    assert_eq!(rows[0]["effort"], "high");
    assert_eq!(rows[2]["agent"], "default");
    assert_eq!(
        rows[2]["name"], "task: task-3",
        "an unnamed child keeps its task-N label"
    );
    assert_eq!(rows[3]["effort"], "high");
}

#[tokio::test]
async fn task_defaults_and_the_session_choice_reach_unnamed_children() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(
        CORE_TOOL_PROFILE,
        Some("[agents]\ntask_model = \"task-model\"\ntask_effort = \"low\"\n"),
    );
    let provider = Arc::new(RoleProvider::new());
    let mut agent = role_parent(provider.clone()).await;
    run_tasks(&agent, json!([{"task": "job-defaults"}])).await;
    let seen = provider.seen("job-defaults");
    assert_eq!(
        (seen.model.as_str(), seen.effort.as_deref()),
        ("task-model", Some("low"))
    );

    agent.set_subagent_model(Some("session-model".into())).unwrap();
    run_tasks(&agent, json!([{"task": "job-session"}])).await;
    let seen = provider.seen("job-session");
    assert_eq!(
        (seen.model.as_str(), seen.effort.as_deref()),
        ("session-model", Some("low"))
    );
}

#[tokio::test]
async fn task_built_in_roles_receive_their_tools_and_effort() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, None);
    let provider = Arc::new(RoleProvider::new());
    let agent = role_parent(provider.clone()).await;
    let parent_tools = agent.tool_names().await;
    assert!(parent_tools.iter().any(|tool| tool == "memory"), "{parent_tools:?}");
    run_tasks(
        &agent,
        json!(
            ["default", "plan", "memory", "worker", "reviewer", "tiny"]
                .iter()
                .map(|role| json!({"agent": role, "task": format!("job-{role}")}))
                .collect::<Vec<_>>()
        ),
    )
    .await;

    let default_tools = provider.seen("job-default").tools;
    assert!(
        ["write", "edit", "bash", "read"]
            .iter()
            .all(|tool| default_tools.iter().any(|seen| seen == tool)),
        "{default_tools:?}"
    );
    for open in ["default", "worker"] {
        let tools = provider.seen(&format!("job-{open}")).tools;
        assert!(!tools.iter().any(|tool| tool == "memory"), "{open}: {tools:?}");
    }
    let declared: [(&str, &[&str], Option<&str>); 6] = [
        ("default", &[], Some("medium")),
        ("worker", &[], Some("medium")),
        (
            "plan",
            &[
                "read",
                "ls",
                "agentgrep",
                "ast_grep",
                "lsp",
                "web_search",
                "webfetch",
                "horon",
                "irc",
            ],
            Some("high"),
        ),
        (
            "memory",
            &[
                "read",
                "ls",
                "agentgrep",
                "context_notes",
                "memory",
                "recall",
                "retain",
                "reflect",
                "memory_edit",
                "learn",
                "irc",
            ],
            Some("low"),
        ),
        (
            "reviewer",
            &["read", "agentgrep", "ls", "ast_grep", "lsp", "bash", "irc"],
            Some("high"),
        ),
        (
            "tiny",
            &[
                "read",
                "ls",
                "agentgrep",
                "edit",
                "replace",
                "write",
                "apply_patch",
                "bash",
                "irc",
            ],
            Some("low"),
        ),
    ];
    for (role, tools, effort) in declared {
        let seen = provider.seen(&format!("job-{role}"));
        assert_eq!(seen.effort.as_deref(), effort, "{role}");
        if tools.is_empty() {
            continue;
        }
        let mut expected: Vec<&str> = tools
            .iter()
            .copied()
            .filter(|tool| default_tools.iter().any(|seen| seen == tool) || *tool == "memory")
            .collect();
        expected.sort_unstable();
        let mut observed: Vec<&str> = seen.tools.iter().map(String::as_str).collect();
        observed.sort_unstable();
        assert_eq!(observed, expected, "{role}");
    }
}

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

#[tokio::test]
async fn task_on_an_unusable_model_runs_on_the_parent_model_and_says_so() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(
        CORE_TOOL_PROFILE,
        Some("[subagents.worker]\nmodel = \"missing-model\"\n"),
    );
    let provider = Arc::new(RoleProvider::new());
    let agent = role_parent(provider.clone()).await;
    let mut updates = crate::bus::Bus::global().subscribe();
    let rows = run_tasks(
        &agent,
        json!([{"agent": "worker", "name": "fallback", "task": "job-missing"}]),
    )
    .await;
    assert_eq!(provider.seen("job-missing").model, "parent-model");
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(rows[0]["model"], "parent-model");
    let note = rows[0]["model_note"].as_str().unwrap();
    assert!(
        note.contains("missing-model") && note.contains("parent-model"),
        "{note}"
    );

    let mut progress = Vec::new();
    loop {
        match updates.try_recv() {
            Ok(crate::bus::BusEvent::BackgroundTaskProgress(event))
                if event.display_name.as_deref() == Some("task: fallback") =>
            {
                progress.extend(event.progress.message);
            }
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    assert_eq!(
        progress.get(..3),
        Some(
            &[
                "queued".to_string(),
                "agent: worker · parent-model (fallback from missing-model) · medium".to_string(),
                "running".to_string(),
            ][..]
        ),
        "{progress:?}"
    );
}

#[tokio::test]
async fn task_naming_a_broken_definition_starts_no_child() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, None);
    let agents = crate::storage::horon_agent_dir().unwrap().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("worker.md"),
        "---\nname: worker\ndescription: never closed\n",
    )
    .unwrap();
    let provider = Arc::new(RoleProvider::new());
    let agent = role_parent(provider.clone()).await;
    let error = agent
        .execute_tool(
            "task",
            json!({"blocking": true, "tasks": [{"task": "job-ok"}, {"agent": "worker", "task": "job-broken"}]}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("could not be read"), "{error}");
    assert!(provider.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn delegation_guidance_names_the_core_roles_and_custom_ones() {
    let _guard = crate::storage::lock_test_env();
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, None);
    let agents = crate::storage::horon_agent_dir().unwrap().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("ui-review.md"),
        "---\nname: ui-review\ndescription: \"Reviews UI\\nchanges `fast`\"\n---\n\nReview the UI.\n",
    )
    .unwrap();
    let agent = role_parent(Arc::new(RoleProvider::new())).await;
    let tools = agent.tool_definitions_for_debug().await;
    let prompt = agent.build_request_system_prompt(&tools).static_part;
    assert!(
        prompt.contains("Roles: plan (read-only plan), worker (implements a plan), tiny (small mechanical edit)"),
        "{prompt}"
    );
    assert!(
        prompt.contains("- Custom roles: ui-review (Reviews UI changes fast)."),
        "{prompt}"
    );
}
