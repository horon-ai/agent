#![cfg_attr(test, allow(clippy::await_holding_lock))]

use std::sync::Arc;

use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptSource};
use horon_agent_base::durable_input::DurableInputStore;
use horon_agent_base::durable_runtime::InputPhase;

use super::Agent;
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;

struct NoopProvider;

#[async_trait::async_trait]
impl Provider for NoopProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Err(anyhow::anyhow!("the durable input tests never reach the provider"))
    }

    fn name(&self) -> &str {
        "durable-input-test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(NoopProvider)
    }
}

struct Sandbox {
    _dir: tempfile::TempDir,
    home: std::path::PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let home = dir.path().to_path_buf();
        crate::env::set_var("HORON_HOME", &home);
        Self { _dir: dir, home }
    }

    fn journal_root(&self) -> std::path::PathBuf {
        self.home.join(crate::durable_runtime::JOURNAL_DIR_NAME)
    }

    fn store(&self, session_id: &str) -> DurableInputStore {
        DurableInputStore::open_in(&self.journal_root(), session_id).expect("open the input store")
    }
}

fn message(content: &str) -> SoftInterruptMessage {
    SoftInterruptMessage {
        content: content.to_string(),
        images: Vec::new(),
        urgent: false,
        source: SoftInterruptSource::User,
        client_id: None,
        input_id: None,
    }
}

async fn test_agent() -> Agent {
    let provider: Arc<dyn Provider> = Arc::new(NoopProvider);
    let registry = Registry::new(provider.clone()).await;
    Agent::new(provider, registry)
}

#[tokio::test]
async fn durable_input_accept_then_restart_restores_pending_exactly_once() {
    let _guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let _session = "ses_app_durable_accept";
    let mut agent = test_agent().await;
    agent.session.save_prepared().expect("save the session");
    let session_id = agent.session_id().to_string();

    let accepted = crate::durable_input_runtime::accept(&session_id, message("restore me once"))
        .await
        .expect("accept the input");
    assert!(!accepted.already_live);

    let provider: Arc<dyn Provider> = Arc::new(NoopProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut restored = Agent::new(provider, registry);
    restored.restore_session(&session_id).expect("restore the session");
    assert_eq!(
        restored.soft_interrupt_count(),
        1,
        "the accepted input restores as pending"
    );

    let mut second = Agent::new(Arc::new(NoopProvider), Registry::new(Arc::new(NoopProvider)).await);
    second.restore_session(&session_id).expect("restore again");
    assert_eq!(
        second.soft_interrupt_count(),
        1,
        "restoring twice yields one queue entry, not a duplicate"
    );

    let mut store = sandbox.store(&session_id);
    assert_eq!(store.live_messages().expect("live").len(), 1);
}

#[tokio::test]
async fn durable_input_started_without_terminal_is_in_doubt_and_not_reinjected() {
    let _guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let _session = "ses_app_durable_in_doubt";
    let mut agent = test_agent().await;
    agent.session.save_prepared().expect("save the session");
    let session_id = agent.session_id().to_string();

    let accepted = crate::durable_input_runtime::accept(&session_id, message("maybe it ran"))
        .await
        .expect("accept");
    let started = crate::durable_input_runtime::start(&session_id, vec![accepted.input_id.clone()], None).await;
    assert_eq!(started, vec![accepted.input_id.clone()], "started is synced");

    let provider: Arc<dyn Provider> = Arc::new(NoopProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut restored = Agent::new(provider, registry);
    restored.restore_session(&session_id).expect("restore the session");

    assert_eq!(
        restored.soft_interrupt_count(),
        0,
        "an input with no terminal row is never auto-reinjected"
    );
    let mut store = sandbox.store(&session_id);
    assert_eq!(
        store.phase_of(&accepted.input_id).expect("phase"),
        InputPhase::InDoubt,
        "recovery seals it in doubt instead of guessing"
    );
    let report = store.recover(&[]).expect("recover again");
    assert!(report.pending.is_empty());
    assert_eq!(report.already_in_doubt, vec![accepted.input_id.clone()]);
}
