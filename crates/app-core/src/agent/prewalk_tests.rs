//! `[prewalk]` acceptance tests: one per line of issue #70's checklist.

use super::*;
use async_trait::async_trait;
use std::sync::Mutex as StdMutex;

use crate::auth::test_sandbox::AuthTestSandbox;
use crate::provider::{EventStream, RouteSelection};

const START_MODEL: &str = "plan-model";
const EXEC_MODEL: &str = "exec-model";
const PLANNING_MODEL: &str = "deep-model";
const PROFILE: &str = "prewalk-gw";

/// Write the sandbox config, with an optional `[providers.<name>.roles]` block
/// placed before `[prewalk]` so a `role:<name>` `into` can resolve.
fn write_config_with_roles(sandbox: &AuthTestSandbox, prewalk: &str, plan_mode: bool, roles: &str) {
    std::fs::write(
        sandbox.root().join("config.toml"),
        format!(
            "[tools]\nplan_mode = {plan_mode}\n\n[providers.{PROFILE}]\ndefault_model = \"{START_MODEL}\"\n\n{roles}[prewalk]\n{prewalk}"
        ),
    )
    .expect("write config file");
    crate::config::Config::invalidate_cache();
    crate::env::set_var("HORON_AGENT_NAMED_PROVIDER_PROFILE", PROFILE);
}

fn text_stream(text: &str) -> EventStream {
    Box::pin(futures::stream::iter(vec![
        Ok(StreamEvent::TextDelta(text.to_string())),
        Ok(StreamEvent::MessageEnd {
            stop_reason: Some("end_turn".to_string()),
        }),
    ]))
}

/// A provider that serves both models and remembers which one each request used.
struct PrewalkProvider {
    model: StdMutex<String>,
    calls: StdMutex<Vec<String>>,
}

impl PrewalkProvider {
    fn new() -> Self {
        Self {
            model: StdMutex::new(START_MODEL.to_string()),
            calls: StdMutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }
}

#[async_trait]
impl Provider for PrewalkProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let model = self.model.lock().expect("model lock").clone();
        self.calls.lock().expect("calls lock").push(model);
        Ok(text_stream("done"))
    }

    fn name(&self) -> &str {
        "prewalk-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn model(&self) -> String {
        self.model.lock().expect("model lock").clone()
    }

    fn set_model(&self, model: &str) -> anyhow::Result<()> {
        *self.model.lock().expect("model lock") = model.to_string();
        Ok(())
    }

    fn set_route_selection(&self, selection: &RouteSelection) -> anyhow::Result<()> {
        *self.model.lock().expect("model lock") = selection.model.clone();
        Ok(())
    }

    /// The catalog is what `prewalk` checks an `into` value against, so it has
    /// to offer both models this test switches between.
    fn available_models_for_switching(&self) -> Vec<String> {
        vec![
            START_MODEL.to_string(),
            EXEC_MODEL.to_string(),
            PLANNING_MODEL.to_string(),
        ]
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            model: StdMutex::new(self.model()),
            calls: StdMutex::new(Vec::new()),
        })
    }
}

fn setup(prewalk: &str, plan_mode: bool) -> (AuthTestSandbox, Arc<PrewalkProvider>, Agent) {
    setup_with_roles(prewalk, plan_mode, "")
}

fn setup_with_roles(prewalk: &str, plan_mode: bool, roles: &str) -> (AuthTestSandbox, Arc<PrewalkProvider>, Agent) {
    let sandbox = AuthTestSandbox::new().expect("isolated home");
    write_config_with_roles(&sandbox, prewalk, plan_mode, roles);
    let provider = Arc::new(PrewalkProvider::new());
    let provider_dyn: Arc<dyn Provider> = provider.clone();
    let agent = Agent::new(provider_dyn, Registry::empty());
    (sandbox, provider, agent)
}

fn on(into: &str) -> String {
    format!("enabled = true\ninto = \"{into}\"\n")
}

/// One todo write, as the tool would leave it on disk.
fn write_todo(agent: &Agent, id: &str) {
    let todo = crate::todo::TodoItem {
        id: id.to_string(),
        content: format!("step {id}"),
        status: "pending".to_string(),
        priority: "medium".to_string(),
        ..Default::default()
    };
    crate::todo::save_todos(&agent.session.id, &[todo]).expect("todo write");
}

async fn run(agent: &mut Agent) {
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "go".into(),
            cache_control: None,
        }],
    );
    agent.run_turn(false).await.expect("turn completes");
}

#[tokio::test]
async fn prewalk_switch_lands_on_the_request_after_the_first_todo_write() {
    let (_home, provider, mut agent) = setup(&on(EXEC_MODEL), false);
    run(&mut agent).await;
    assert_eq!(provider.calls(), vec![START_MODEL.to_string()], "no todo write yet");

    write_todo(&agent, "t1");
    run(&mut agent).await;

    assert_eq!(
        provider.calls(),
        vec![START_MODEL.to_string(), EXEC_MODEL.to_string()],
        "the request after the todo write uses the execution model"
    );
    assert_eq!(agent.provider_model(), EXEC_MODEL);
    assert!(
        agent.session.model.as_deref() == Some(EXEC_MODEL),
        "the switch is persisted"
    );
}
