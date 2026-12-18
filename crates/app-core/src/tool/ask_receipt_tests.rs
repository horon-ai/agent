//! Receipt-ledger tests: the pending check, the digest comparison, and the claim
//! as one serialized decision against the real durable journal.

use super::*;
use crate::protocol::AskSelection;
use serde_json::json;

struct IsolatedHome {
    _lock: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("isolated agent home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            _lock: lock,
            dir,
            previous,
        }
    }

    fn journal_root(&self) -> std::path::PathBuf {
        self.dir.path().join(crate::durable_runtime::JOURNAL_DIR_NAME)
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn selection(question_id: &str, label: &str) -> AskSelection {
    AskSelection {
        question_id: question_id.to_string(),
        selected: vec![label.to_string()],
    }
}

fn restarted_ledger(session_id: &str) -> Arc<AnswerLedger> {
    forget_ledger_for_test(session_id);
    ledger_for(session_id)
}

fn journal_controls(root: &std::path::Path, session_id: &str) -> Vec<(String, Option<serde_json::Value>)> {
    let store = DurableRuntimeStore::open_in(root, session_id).expect("open the journal");
    store
        .state()
        .controls
        .iter()
        .map(|(id, entry)| (id.clone(), entry.result.clone()))
        .collect()
}

#[tokio::test]
async fn ask_answer_receipts_replay_survives_a_restart() {
    let home = IsolatedHome::new();
    let session = "ask_receipts_replay_restart";
    let answers = vec![selection("scope", "second")];
    let digest = answer_digest("ask-1", "answer-1", &answers);

    {
        let ledger = restarted_ledger(session);
        assert!(matches!(
            ledger.begin("ask-1", "answer-1", &digest, true).await,
            AnswerDecision::Claimed
        ));
        ledger
            .complete("ask-1", &digest, json!({"resolved": true}))
            .await
            .expect("terminal");
    }

    let reopened = restarted_ledger(session);
    match reopened.begin("ask-1", "answer-1", &digest, true).await {
        AnswerDecision::Replay { result } => assert_eq!(result["resolved"], json!(true)),
        other => panic!("a recorded answer replays after a restart, got {other:?}"),
    }
    assert_eq!(
        journal_controls(&home.journal_root(), session).len(),
        1,
        "a replay writes nothing"
    );
}
