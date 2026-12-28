//! `checkpoint` and `rewind`: the pair is opt-in, a call only queues the
//! intent, and each rejection names the state that made the call useless.

use super::{Pending, RewindTool, clear_pending, marker_message, pending_request};
use crate::agent::Agent;
use crate::message::Role;
use crate::provider::{EventStream, Provider};
use crate::tool::{Registry, Tool, ToolContext, ToolExecutionMode};
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;

struct StubProvider;

#[async_trait]
impl Provider for StubProvider {
    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        anyhow::bail!("the stub provider is never called")
    }

    fn name(&self) -> &str {
        "checkpoint-stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

fn text_block(text: &str) -> Vec<crate::message::ContentBlock> {
    vec![crate::message::ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    }]
}

fn context(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "checkpoint-message".to_string(),
        tool_call_id: "checkpoint-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// An isolated home plus an agent whose transcript is stored, so the tools can
/// read the history they decide against.
struct Fixture {
    _sandbox: crate::auth::test_sandbox::AuthTestSandbox,
    agent: Agent,
}

impl Fixture {
    async fn new() -> Self {
        let sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("test sandbox");
        std::fs::write(sandbox.root().join("config.toml"), "[tools]\ncheckpoint = true\n").expect("write config");
        crate::config::invalidate_config_cache();
        let provider: Arc<dyn Provider> = Arc::new(StubProvider);
        let registry = Registry::new(provider.clone()).await;
        let mut agent = Agent::new(provider, registry);
        agent.add_message(Role::User, text_block("try the parser rewrite"));
        agent.add_message(Role::Assistant, text_block("rewriting the parser now"));
        agent.save_session().expect("store the transcript");
        clear_pending(agent.session_id());
        Self {
            _sandbox: sandbox,
            agent,
        }
    }

    fn ctx(&self) -> ToolContext {
        context(self.agent.session_id())
    }

    /// Put a committed checkpoint record on disk, as a settled turn would.
    fn store_marker(&mut self) {
        let (role, content, display_role) = marker_message();
        self.agent.add_message_with_display_role(role, content, display_role);
        self.agent.save_session().expect("store the checkpoint");
    }
}

#[tokio::test]
async fn rewind_refuses_an_empty_report_and_a_missing_checkpoint() {
    let mut fixture = Fixture::new().await;
    let ctx = fixture.ctx();
    let tool = RewindTool::new();

    let empty = tool
        .execute(json!({"report": "   "}), ctx.clone())
        .await
        .expect_err("an empty report discards the only record of the branch");
    assert!(empty.to_string().contains("non-empty report"), "{empty}");

    let missing = tool
        .execute(json!({"report": "the rewrite broke the lexer"}), ctx.clone())
        .await
        .expect_err("there is no checkpoint to rewind to");
    assert!(missing.to_string().contains("No checkpoint is active"), "{missing}");
    assert_eq!(pending_request(&ctx.session_id), None);

    fixture.store_marker();
    // A dry run answers what the rewind would do and queues nothing, report
    // or not.
    let preview = tool
        .execute(json!({"dry_run": true}), ctx.clone())
        .await
        .expect("a dry run checks a committed checkpoint");
    assert!(
        preview.output.starts_with("Dry run: a rewind now would fold"),
        "{}",
        preview.output
    );
    assert_eq!(pending_request(&ctx.session_id), None, "a dry run queues nothing");

    let with_report = tool
        .execute(json!({"report": "  the rewrite broke the lexer  "}), ctx.clone())
        .await
        .expect("a committed checkpoint can be rewound to");
    assert!(
        with_report.output.contains("When this turn ends"),
        "{}",
        with_report.output
    );
    assert_eq!(
        pending_request(&ctx.session_id),
        Some(Pending::Rewind {
            report: "the rewrite broke the lexer".to_string()
        }),
        "the report is stored trimmed"
    );

    // Calling rewind a second time in the same turn must refuse instead of
    // silently overwriting the queued report, while dry_run remains allowed.
    let duplicate = tool
        .execute(json!({"report": "second report"}), ctx.clone())
        .await
        .expect_err("duplicate rewind in the same turn must fail");
    assert!(duplicate.to_string().contains("already queued a rewind"), "{duplicate}");
    assert_eq!(
        pending_request(&ctx.session_id),
        Some(Pending::Rewind {
            report: "the rewrite broke the lexer".to_string()
        })
    );
    let preview_after = tool
        .execute(json!({"dry_run": true}), ctx)
        .await
        .expect("dry_run stays readable while rewind is queued");
    assert!(preview_after.output.starts_with("Dry run:"), "{}", preview_after.output);
    clear_pending(fixture.agent.session_id());
}
