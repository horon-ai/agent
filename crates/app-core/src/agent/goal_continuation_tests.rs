use super::*;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use horon_agent_agent_runtime::goal_continuation::{GOAL_CONTINUATION_CAP, GOAL_CONTINUATION_MESSAGE};

use crate::provider::EventStream;

#[derive(Clone)]
struct CountingProvider {
    requests: Arc<AtomicUsize>,
}

impl CountingProvider {
    fn new() -> Self {
        Self {
            requests: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn answer(&self) -> EventStream {
        self.requests.fetch_add(1, Ordering::SeqCst);
        Box::pin(futures::stream::iter(vec![
            Ok(StreamEvent::TextDelta("working".into())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            }),
        ]))
    }
}

#[async_trait::async_trait]
impl Provider for CountingProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        Ok(self.answer())
    }

    async fn complete_split(
        &self,
        _: &[Message],
        _: &[ToolDefinition],
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<EventStream> {
        Ok(self.answer())
    }

    fn name(&self) -> &str {
        "goal-continuation-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn new_agent() -> (Agent, CountingProvider) {
    let provider = CountingProvider::new();
    let agent = Agent::new(Arc::new(provider.clone()), Registry::empty());
    (agent, provider)
}

fn attach_goal(agent: &Agent, title: &str) -> crate::goal::Goal {
    let goal = crate::goal::create_goal(
        crate::goal::GoalCreateInput {
            title: title.to_string(),
            scope: crate::goal::GoalScope::Global,
            ..crate::goal::GoalCreateInput::default()
        },
        None,
    )
    .expect("create the goal");
    crate::goal::attach_goal_to_session(agent.session_id(), &goal, None).expect("attach the goal");
    goal
}

#[tokio::test]
async fn a_turn_loop_with_an_active_goal_keeps_asking_until_the_cap() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    let (mut with_goal, goal_provider) = new_agent();
    attach_goal(&with_goal, "ship the release");
    with_goal.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "start the release".into(),
            cache_control: None,
        }],
    );

    with_goal.run_turn(false).await.expect("the run completes");

    let goal_requests = goal_provider.request_count();
    let continuations = with_goal
        .session
        .active_context()
        .iter()
        .filter(|message| {
            message.content.iter().any(|block| match block {
                ContentBlock::Text { text, .. } => {
                    text.starts_with(GOAL_CONTINUATION_MESSAGE) && text.ends_with("ship the release")
                }
                _ => false,
            })
        })
        .count();
    println!("active goal: requests={goal_requests} continuations={continuations} cap={GOAL_CONTINUATION_CAP}");
    assert_eq!(
        continuations,
        usize::from(GOAL_CONTINUATION_CAP),
        "the run spends the whole cap and no more"
    );
    assert_eq!(
        goal_requests,
        usize::from(GOAL_CONTINUATION_CAP) + 1,
        "one initial request plus one per continuation"
    );

    let (mut without_goal, plain_provider) = new_agent();
    without_goal.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "start the release".into(),
            cache_control: None,
        }],
    );

    without_goal.run_turn(false).await.expect("the run completes");

    let plain_requests = plain_provider.request_count();
    println!("no goal: requests={plain_requests}");
    assert_eq!(plain_requests, 1, "a session with no goal asks once and stops");
    assert!(
        goal_requests > plain_requests,
        "an active goal asks more than a plain session, got {goal_requests} against {plain_requests}"
    );
}
