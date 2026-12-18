//! Rewind branch summary: the report is written for the discarded branch, the
//! rewind itself never depends on it, and undo takes it back with the branch.

use super::*;
use crate::compaction::rewind_summary::RewindSummaryCompleter;
use crate::provider::{EventStream, Provider};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};

struct SummaryProvider;

#[async_trait]
impl Provider for SummaryProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        anyhow::bail!("the rewind summary tests never send a request")
    }

    fn name(&self) -> &str {
        "rewind-summary-test"
    }

    fn model(&self) -> String {
        "rewind-summary-test-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

/// Answers with a fixed report, fails, or records the request it was handed.
struct ScriptedSummaryCompleter {
    answer: std::result::Result<String, anyhow::Error>,
    seen: Mutex<Vec<crate::aux_completion::CompletionRequest>>,
}

impl ScriptedSummaryCompleter {
    fn answering(answer: &str) -> Self {
        Self {
            answer: Ok(answer.to_string()),
            seen: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl RewindSummaryCompleter for ScriptedSummaryCompleter {
    async fn complete(&self, request: crate::aux_completion::CompletionRequest) -> anyhow::Result<String> {
        self.seen.lock().unwrap().push(request);
        match &self.answer {
            Ok(text) => Ok(text.clone()),
            Err(error) => Err(anyhow::anyhow!("{error}")),
        }
    }
}

fn text_block(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    }]
}

/// An agent with four visible messages, saved so a rewind has a durable head.
///
/// The caller owns the sandbox: taking the process lock twice in one test would
/// deadlock, so a test that wants two agents reuses one sandbox.
async fn summary_agent() -> Agent {
    let provider: Arc<dyn Provider> = Arc::new(SummaryProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    agent.add_message(Role::User, text_block("try the parser rewrite"));
    agent.add_message(Role::Assistant, text_block("rewriting the parser now"));
    agent.add_message(Role::User, text_block("that broke the lexer"));
    agent.add_message(Role::Assistant, text_block("the lexer now fails on quotes"));
    agent.session.save().unwrap();
    agent
}

/// One agent inside its own sandbox.
async fn summary_fixture() -> (crate::auth::test_sandbox::AuthTestSandbox, Agent) {
    let sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("test sandbox");
    let agent = summary_agent().await;
    (sandbox, agent)
}

const REPORT: &str = "\
## What was tried
Rewrote the parser to keep the lexer untouched.

## What failed and why
The lexer still tokenises quotes, so the rewrite could not reach a passing build.
";

/// The stored texts of the session, oldest first.
fn stored_texts(agent: &Agent) -> Vec<String> {
    agent
        .session
        .history_messages()
        .unwrap()
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn visible_count(agent: &Agent) -> usize {
    agent.session.history_snapshot().unwrap().rewind_target_count()
}

#[tokio::test]
async fn rewind_summary_undo_removes_the_report_and_restores_messages() {
    let (_sandbox, mut agent) = summary_fixture().await;
    let before = stored_texts(&agent);
    let completer = ScriptedSummaryCompleter::answering(REPORT);

    agent
        .rewind_to_message_and_summarise(2, true, true, 1500, &completer)
        .expect("the rewind succeeds");
    assert_eq!(visible_count(&agent), 2);

    let restored = agent.undo_rewind().expect("the undo succeeds");

    assert_eq!(restored, 2, "both discarded messages come back");
    assert_eq!(
        stored_texts(&agent),
        before,
        "the undo drops the summary along with the rewind"
    );
    assert!(agent.rewind_undo_snapshot.is_none());
}
