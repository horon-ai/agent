use super::*;
use crate::durable_runtime::{RunStarted, RunStopped, StopCause, read_journal_records};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

struct Gate {
    started: Arc<tokio::sync::Semaphore>,
    release: Mutex<Option<Receiver<()>>>,
}

impl Gate {
    fn enter_and_wait(&self) {
        self.started.add_permits(1);
        let receiver = self.release.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(receiver) = receiver {
            let _ = receiver.recv();
        }
    }
}

struct CountingEffect {
    aborts: AtomicUsize,
    cancels: AtomicUsize,
    gate: Option<Arc<Gate>>,
}

impl Default for CountingEffect {
    fn default() -> Self {
        Self {
            aborts: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            gate: None,
        }
    }
}

impl CountingEffect {
    fn applications(&self) -> usize {
        self.aborts.load(Ordering::SeqCst) + self.cancels.load(Ordering::SeqCst)
    }
}

impl ControlEffect for CountingEffect {
    fn abort_run(&self, run_id: Option<&str>) -> Result<Value, String> {
        self.aborts.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            gate.enter_and_wait();
        }
        Ok(json!({ "aborted": true, "run_id": run_id }))
    }

    fn cancel_inputs(&self, input_ids: &[String]) -> Result<Value, String> {
        self.cancels.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            gate.enter_and_wait();
        }
        Ok(json!({ "cancelled": input_ids }))
    }
}

fn ledger(root: &std::path::Path, session: &str, terminal_cap: usize, nonterminal_cap: usize) -> ControlLedger {
    ControlLedger::new(Some(root.to_path_buf()), session, terminal_cap, nonterminal_cap)
}

fn cancel_action() -> ControlAction {
    ControlAction::cancel_inputs(&["input-1".to_string()])
}

fn journal_control_rows(root: &std::path::Path, session: &str) -> Vec<(String, String, Option<Value>)> {
    let mut store = DurableRuntimeStore::open_in(root, session).expect("open the control journal");
    let path = store.journal_path().to_path_buf();
    let records = read_journal_records(&path).expect("read the control journal");
    let _ = store.snapshot().expect("replay the control journal");
    records
        .iter()
        .filter_map(|record| match &record.payload {
            Payload::ControlApplying(applying) => Some((record.id.clone(), applying.digest.clone(), None)),
            Payload::ControlTerminal(terminal) => {
                Some((record.id.clone(), String::new(), Some(terminal.result.clone())))
            }
            _ => None,
        })
        .collect()
}

fn seed_run(root: &std::path::Path, session: &str, run_id: &str, stop: Option<StopCause>) {
    let mut store = DurableRuntimeStore::open_in(root, session).expect("open the control journal");
    store
        .append(run_id, Payload::RunStarted(RunStarted::new(None)))
        .expect("run started");
    if let Some(cause) = stop {
        store
            .append(run_id, Payload::RunStopped(RunStopped::new(cause, None)))
            .expect("run stopped");
    }
}

fn run_id(tag: &str) -> String {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, format!("horon-run/{tag}").as_bytes()).to_string()
}

#[tokio::test]
async fn an_applying_receipt_from_a_previous_process_is_indeterminate() {
    let temp = tempfile::tempdir().expect("tempdir");
    let session = "control-session-restart";
    let action = cancel_action();
    let digest = action.digest().expect("digest");
    let id = record_id(session, "op-crashed");
    {
        let mut store = DurableRuntimeStore::open_in(temp.path(), session).expect("open the control journal");
        store
            .append(
                &id,
                Payload::ControlApplying(ControlApplying {
                    action: action.label().to_string(),
                    digest,
                }),
            )
            .expect("the previous process claimed the operation");
    }

    let effect = Arc::new(CountingEffect::default());
    let restarted = ledger(temp.path(), session, TERMINAL_CAP, NONTERMINAL_CAP);
    let outcome = restarted.apply("op-crashed", &action, effect.clone()).await;
    assert_eq!(outcome.label(), "indeterminate");
    assert_eq!(effect.applications(), 0, "an interrupted claim is never re-applied");

    let again = ledger(temp.path(), session, TERMINAL_CAP, NONTERMINAL_CAP)
        .apply("op-crashed", &action, effect.clone())
        .await;
    assert_eq!(again.label(), "indeterminate");
    assert_eq!(effect.applications(), 0);
}

#[tokio::test]
async fn an_abort_naming_a_replaced_run_does_not_cancel() {
    let temp = tempfile::tempdir().expect("tempdir");
    let session = "control-session-stale";
    let old_run = run_id("stale-old");
    let new_run = run_id("stale-new");
    seed_run(temp.path(), session, &old_run, Some(StopCause::Completed));
    seed_run(temp.path(), session, &new_run, None);

    let ledger = ledger(temp.path(), session, TERMINAL_CAP, NONTERMINAL_CAP);
    let effect = Arc::new(CountingEffect::default());
    let outcome = ledger
        .apply("op-stale", &ControlAction::abort_run(old_run.clone()), effect.clone())
        .await;
    match &outcome {
        ControlOutcome::StaleRun {
            expected_run_id,
            current_run_id,
        } => {
            assert_eq!(expected_run_id, &old_run);
            assert_eq!(current_run_id.as_deref(), Some(new_run.as_str()));
        }
        other => panic!("expected stale_run, got {other:?}"),
    }
    assert_eq!(effect.applications(), 0, "the new run must not be cancelled");

    let replay = ledger
        .apply("op-stale", &ControlAction::abort_run(old_run), effect.clone())
        .await;
    assert_eq!(replay.label(), "replayed", "the stale answer is a receipt too");
    assert_eq!(
        replay.result().and_then(|result| result["status"].as_str()),
        Some("stale_run"),
        "the retry must return the stored stale_run answer"
    );
    assert_eq!(effect.applications(), 0);
}

#[tokio::test]
async fn manual_qa_a_dropped_response_returns_the_stored_result_on_retry() {
    let temp = tempfile::tempdir().expect("tempdir");
    let session = "control-session-qa-lost";
    let action = cancel_action();
    let effect = Arc::new(CountingEffect::default());

    let applied = ledger(temp.path(), session, TERMINAL_CAP, NONTERMINAL_CAP)
        .apply("op-qa-lost", &action, effect.clone())
        .await;
    let stored = applied.result().cloned().expect("the request applied");
    assert_eq!(effect.applications(), 1);
    drop(applied);

    let retried = ledger(temp.path(), session, TERMINAL_CAP, NONTERMINAL_CAP)
        .apply("op-qa-lost", &action, effect.clone())
        .await;
    assert_eq!(retried.label(), "replayed");
    assert_eq!(retried.result(), Some(&stored));
    assert_eq!(effect.applications(), 1, "exactly one apply");

    let rows = journal_control_rows(temp.path(), session);
    let id = record_id(session, "op-qa-lost");
    let applying = rows
        .iter()
        .filter(|(row_id, _, result)| row_id == &id && result.is_none())
        .count();
    let terminal = rows
        .iter()
        .filter(|(row_id, _, result)| row_id == &id && result.is_some())
        .count();
    assert_eq!(applying, 1, "one claim row");
    assert_eq!(terminal, 1, "one terminal row");
}
