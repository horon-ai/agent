//! What the turn loop stores when a call ends in each way it can end.
//!
//! The verdict is stored so a later reader never has to re-derive `ok` or
//! `failed` from the text. These tests drive one real round through each loop
//! and read the stored blocks back: the successful call's own verdict travels,
//! a refusal is `rejected` because it never ran, and an error from a tool that
//! ran is `failed`.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::tool::{ConcurrencyClass, Tool, ToolEffects, ToolOutput, ToolRejected, ToolVerdict};

use super::*;

/// What the double does for one call, selected by the call's input key.
enum Outcome {
    /// The tool ran and reported this verdict itself.
    Reports(ToolVerdict),
    /// Refused before it ran, the way the registry refuses a call.
    Reject,
    /// Ran and failed.
    Fail,
}

/// One `read` double whose answer depends on the requested key, so a single
/// allowed tool name can produce every outcome in one round.
struct VerdictTool;

#[async_trait::async_trait]
impl Tool for VerdictTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "verdict store test double"
    }

    fn parameters_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn concurrency_class(&self) -> ConcurrencyClass {
        ConcurrencyClass::Concurrent
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read()
    }

    async fn execute(&self, input: Value, _: ToolContext) -> Result<ToolOutput> {
        let outcome = match input["key"].as_str().unwrap_or_default() {
            "partial" => Outcome::Reports(ToolVerdict::Partial),
            "reject" => Outcome::Reject,
            "fail" => Outcome::Fail,
            _ => Outcome::Reports(ToolVerdict::Ok),
        };
        match outcome {
            Outcome::Reports(verdict) => Ok(ToolOutput::new("payload").with_verdict(verdict)),
            Outcome::Reject => Err(ToolRejected("denied by policy".to_string()).into()),
            Outcome::Fail => Err(anyhow::anyhow!("the tool failed")),
        }
    }
}

async fn registry_with_verdict_tool() -> Registry {
    let registry = Registry::empty();
    registry
        .register("read".to_string(), Arc::new(VerdictTool) as Arc<dyn Tool>)
        .await;
    registry
}

fn one_round() -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for (id, key) in [
        ("call-ok", "ok"),
        ("call-partial", "partial"),
        ("call-rejected", "reject"),
        ("call-failed", "fail"),
    ] {
        events.extend(crate::agent::tests::shared_tool_use(id, "read", &json!({ "key": key })));
    }
    events.push(crate::agent::tests::shared_round_end());
    events
}

/// Stored `(tool_use_id, verdict, is_error)` in transcript order.
fn stored_verdicts(agent: &Agent) -> Vec<(String, Option<ToolVerdict>, Option<bool>)> {
    agent
        .session
        .active_context()
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                verdict,
                ..
            } => Some((tool_use_id.clone(), *verdict, *is_error)),
            _ => None,
        })
        .collect()
}

fn assert_every_outcome_is_stored(agent: &Agent) {
    let stored = stored_verdicts(agent);
    let expected = vec![
        ("call-ok".to_string(), Some(ToolVerdict::Ok), None),
        ("call-partial".to_string(), Some(ToolVerdict::Partial), None),
        ("call-rejected".to_string(), Some(ToolVerdict::Rejected), Some(true)),
        ("call-failed".to_string(), Some(ToolVerdict::Failed), Some(true)),
    ];
    assert_eq!(stored, expected, "stored verdicts differ: {stored:?}");

    let history_errors: Vec<(Option<String>, Option<bool>)> = agent
        .get_history(true)
        .into_iter()
        .filter(|row| row.role == "tool")
        .map(|row| (row.tool_data.map(|data| data.id), row.is_error))
        .collect();
    let expected_history = vec![
        (Some("call-ok".to_string()), None),
        (Some("call-partial".to_string()), None),
        (Some("call-rejected".to_string()), Some(true)),
        (Some("call-failed".to_string()), Some(true)),
    ];
    assert_eq!(
        history_errors, expected_history,
        "history rows must propagate is_error only on failed/rejected tool results"
    );
}

#[tokio::test]
async fn the_streaming_round_stores_the_same_verdicts() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    let registry = registry_with_verdict_tool().await;
    let (provider, _prompts) = crate::agent::tests::shared_round_provider(vec![one_round()]);
    let mut agent = Agent::new(provider, registry);
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "run four calls".into(),
            cache_control: None,
        }],
    );

    let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(out).await.unwrap();

    assert_every_outcome_is_stored(&agent);
}

/// A name the session does not allow costs the model one refused result, not
/// the turn: the valid call beside it runs and the turn reaches its answer.
#[tokio::test]
async fn a_tool_the_session_does_not_allow_is_refused_and_the_turn_goes_on() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    for streaming in [false, true] {
        let mut round = crate::agent::tests::shared_tool_use("call-unknown", "nosuchtool", &json!({}));
        round.extend(crate::agent::tests::shared_tool_use(
            "call-ok",
            "read",
            &json!({ "key": "ok" }),
        ));
        round.push(crate::agent::tests::shared_round_end());
        let (provider, _prompts) = crate::agent::tests::shared_round_provider(vec![round]);
        let session = Session::create_with_id(format!("refused-tool-{streaming}"), None, None);
        let allowed = HashSet::from(["read".to_string()]);
        let mut agent = Agent::new_with_session(provider, registry_with_verdict_tool().await, session, Some(allowed));
        agent.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "call a tool that does not exist".into(),
                cache_control: None,
            }],
        );

        if streaming {
            let (out, _rx) = tokio::sync::mpsc::unbounded_channel();
            agent.run_turn_streaming_mpsc(out).await.unwrap();
        } else {
            agent.run_turn(false).await.unwrap();
        }

        assert_eq!(
            stored_verdicts(&agent),
            vec![
                ("call-unknown".to_string(), Some(ToolVerdict::Rejected), Some(true)),
                ("call-ok".to_string(), Some(ToolVerdict::Ok), None),
            ]
        );
    }
}
