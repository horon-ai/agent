//! Run identity and stop provenance: one run id per externally triggered run,
//! one observed cause per stop, and ordering that a late stop cannot break.

use super::*;

use horon_agent_agent_runtime::{StopProvenance, conversation_saved};
use horon_agent_base::durable_runtime::{Payload, RecordKind, StopCause as JournalStopCause};

use crate::provider::EventStream;
use crate::tool::Registry;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct ProvenanceProvider {
    rounds: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    failing: Arc<AtomicBool>,
}

impl ProvenanceProvider {
    fn scripted(rounds: Vec<Vec<StreamEvent>>) -> (Arc<dyn Provider>, Arc<AtomicBool>) {
        let failing = Arc::new(AtomicBool::new(false));
        let provider: Arc<dyn Provider> = Arc::new(Self {
            rounds: Arc::new(Mutex::new(rounds.into())),
            failing: Arc::clone(&failing),
        });
        (provider, failing)
    }
}

#[async_trait::async_trait]
impl Provider for ProvenanceProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("provenance provider failure"));
        }
        let events = self
            .rounds
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![StreamEvent::MessageEnd { stop_reason: None }]);
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "provenance-probe"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn completed_round(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta(text.into()),
        StreamEvent::MessageEnd {
            stop_reason: Some("end_turn".into()),
        },
    ]
}

fn probe_agent(provider: Arc<dyn Provider>) -> Agent {
    let mut agent = Agent::new(provider, Registry::empty());
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "go".into(),
            cache_control: None,
        }],
    );
    agent
}

/// The journal root this test's agent home resolves to.
fn journal_root() -> std::path::PathBuf {
    horon_agent_base::storage::horon_agent_dir()
        .expect("the sandbox home resolves")
        .join(horon_agent_base::durable_runtime::JOURNAL_DIR_NAME)
}

/// Rows one session's journal holds, in order.
fn journal_rows(session_id: &str) -> Vec<(RecordKind, String)> {
    let path = journal_root()
        .join(session_id)
        .join(horon_agent_base::durable_runtime::JOURNAL_FILE_NAME);
    horon_agent_base::durable_runtime::read_journal_records(&path)
        .expect("the journal is readable")
        .into_iter()
        .map(|record| (record.kind, record.id))
        .collect()
}

/// The stop cause the journal recorded for `run_id`, if any.
fn journal_stop_cause(session_id: &str, run_id: &str) -> Option<JournalStopCause> {
    let path = journal_root()
        .join(session_id)
        .join(horon_agent_base::durable_runtime::JOURNAL_FILE_NAME);
    horon_agent_base::durable_runtime::read_journal_records(&path)
        .expect("the journal is readable")
        .into_iter()
        .find_map(|record| match record.payload {
            Payload::RunStopped(stopped) if record.id == run_id => Some(stopped.cause),
            _ => None,
        })
}

/// The runs one session's journal started, in order.
fn journal_started_runs(session_id: &str) -> Vec<String> {
    journal_rows(session_id)
        .into_iter()
        .filter(|(kind, _)| *kind == RecordKind::RunStarted)
        .map(|(_, id)| id)
        .collect()
}

#[tokio::test]
async fn run_stop_provenance_completed_run_records_start_and_completed_stop() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    let (provider, _failing) = ProvenanceProvider::scripted(vec![completed_round("done")]);
    let mut agent = probe_agent(provider);
    let session_id = agent.session.id.clone();

    agent.run_turn(false).await.expect("the turn completes");

    let run = agent.current_run().expect("a run was started");
    assert_eq!(
        journal_started_runs(&session_id),
        vec![run.run_id().to_string()],
        "exactly one run.started row, named by the current run"
    );
    assert_eq!(
        journal_stop_cause(&session_id, run.run_id()),
        Some(JournalStopCause::Completed),
        "the journal records the observed cause"
    );
    let stop = agent.current_stop().expect("the current run has a stop");
    assert_eq!(stop.run_id(), run.run_id());
    assert_eq!(stop.provenance(), StopProvenance::Completed);
    assert!(stop.persisted(), "the stop row reached the journal");
    assert!(agent.stop_history().is_empty(), "nothing arrived late");
    assert_eq!(conversation_saved(&session_id), Some(true));
    assert_eq!(
        agent.turn_state().outcome(),
        Some(TurnOutcome::Stop),
        "TurnOutcome behavior is unchanged"
    );
}
