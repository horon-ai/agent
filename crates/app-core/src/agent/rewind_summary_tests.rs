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

#[tokio::test]
async fn rewind_summary_does_not_apply_stale_report_after_undo_or_aba_rewind() {
    let (_sandbox, mut agent) = summary_fixture().await;
    let before = stored_texts(&agent);

    let prepared = agent
        .prepare_rewind_with_summary(2, true)
        .expect("prepare rewind succeeds");
    assert_eq!(prepared.removed, 2);
    let stale_head = agent.session.selected_event_head();
    let stale_generation = current_rewind_generation(&agent.session.id);
    assert_eq!(visible_count(&agent), 2);

    let restored = agent.undo_rewind().expect("undo succeeds before summary arrives");
    assert_eq!(restored, 2);
    assert_eq!(stored_texts(&agent), before);

    let outcome = agent.finish_rewind_summary(stale_head.as_deref(), stale_generation, Ok(REPORT.to_string()));
    assert_eq!(outcome, RewindSummaryOutcome::Cancelled);
    assert_eq!(
        stored_texts(&agent),
        before,
        "a late summary must not append onto an undone branch"
    );

    // ABA case: rewinding back to the exact same head with summarize=false must
    // still reject the earlier generation's late summary.
    let second = agent
        .prepare_rewind_with_summary(2, false)
        .expect("second rewind succeeds");
    assert_eq!(second.removed, 2);
    assert_eq!(agent.session.selected_event_head(), stale_head);
    let aba_outcome = agent.finish_rewind_summary(stale_head.as_deref(), stale_generation, Ok(REPORT.to_string()));
    assert_eq!(aba_outcome, RewindSummaryOutcome::Cancelled);
    assert!(
        !stored_texts(&agent)
            .iter()
            .any(|text| text.contains("Rewrote the parser")),
        "a late summary from an earlier rewind generation must not apply after an ABA rewind"
    );
}

struct RewindStreamProvider {
    called: Mutex<usize>,
}

#[async_trait]
impl Provider for RewindStreamProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let mut count = self.called.lock().unwrap();
        *count += 1;
        let events = if *count == 1 {
            vec![
                StreamEvent::ToolUseStart {
                    id: "call-rewind".into(),
                    name: "rewind".into(),
                },
                StreamEvent::ToolInputDeltaFor {
                    id: "call-rewind".into(),
                    delta: r#"{"report":"Dead end explored and folded."}"#.into(),
                },
                StreamEvent::ToolUseEndFor {
                    id: "call-rewind".into(),
                },
                StreamEvent::MessageEnd {
                    stop_reason: Some("tool_use".into()),
                },
            ]
        } else {
            vec![
                StreamEvent::TextDelta("Folding exploration now.".into()),
                StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                },
            ]
        };
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "rewind-stream-test"
    }

    fn model(&self) -> String {
        "rewind-stream-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self { called: Mutex::new(0) })
    }
}

#[tokio::test]
async fn model_triggered_checkpoint_rewind_emits_refreshed_history_event_on_stream() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("test sandbox");
    let provider: Arc<dyn Provider> = Arc::new(RewindStreamProvider { called: Mutex::new(0) });
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);

    // Pre-checkpoint conversation (2 visible messages).
    agent.add_message(Role::User, text_block("keep this user prompt"));
    agent.add_message(Role::Assistant, text_block("keep this assistant reply"));
    let (role, content, display_role) = crate::tool::checkpoint::marker_message();
    agent.add_message_with_display_role(role, content, display_role);
    // Post-checkpoint exploration that should be folded away.
    agent.add_message(Role::User, text_block("explore dead end"));
    agent.session.save().unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    agent
        .run_turn_streaming_mpsc(tx)
        .await
        .expect("streaming rewind turn succeeds");

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }

    let history = events
        .iter()
        .find_map(|event| match event {
            ServerEvent::History(history) => Some(history),
            _ => None,
        })
        .expect("checkpoint rewind must emit a refreshed ServerEvent::History snapshot");
    assert_eq!(history.id, 0);
    assert_eq!(history.session_id, agent.session_id());
    let rendered_texts: Vec<&str> = history.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(
        rendered_texts,
        vec!["keep this user prompt", "keep this assistant reply"],
        "folded post-checkpoint messages must be absent from the live History push: {rendered_texts:?}"
    );
}
