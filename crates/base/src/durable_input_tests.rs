use super::*;

use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptSource};

struct Sandbox {
    _dir: tempfile::TempDir,
    home: std::path::PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let home = dir.path().to_path_buf();
        Self { _dir: dir, home }
    }

    fn journal_root(&self) -> std::path::PathBuf {
        self.home.join(crate::durable_runtime::JOURNAL_DIR_NAME)
    }

    fn store(&self, session_id: &str) -> DurableInputStore {
        DurableInputStore::open_in(&self.journal_root(), session_id).expect("open the input store")
    }

    fn set_home(&self) {
        crate::env::set_var("HORON_HOME", &self.home);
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

fn message_with_client(content: &str, client_id: &str) -> SoftInterruptMessage {
    SoftInterruptMessage {
        client_id: Some(client_id.to_string()),
        ..message(content)
    }
}

#[test]
fn durable_input_accept_survives_restart_exactly_once() {
    let _guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    sandbox.set_home();
    let session = "ses_durable_input_accept";

    let mut store = sandbox.store(session);
    let mut queued = message("survive the restart");
    let accepted = store.accept(&mut queued).expect("accept the input");
    assert!(!accepted.already_live);
    assert_eq!(queued.input_id.as_deref(), Some(accepted.input_id.as_str()));
    drop(store);

    let mut reopened = sandbox.store(session);
    let first = reopened.recover(&[]).expect("recover after restart");
    assert_eq!(first.pending.len(), 1, "the accepted input restores once");
    assert_eq!(first.pending[0].content, "survive the restart");
    assert_eq!(first.pending[0].input_id.as_deref(), Some(accepted.input_id.as_str()));

    let second = reopened.recover(&[]).expect("recover a second time");
    assert_eq!(
        second.pending.len(),
        1,
        "restoring twice yields one entry, not a duplicate"
    );
    assert_eq!(second.pending[0].input_id, first.pending[0].input_id);
}

#[test]
fn durable_input_started_without_terminal_becomes_in_doubt_and_is_not_reinjected() {
    let _guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    sandbox.set_home();
    let session = "ses_durable_input_in_doubt";

    let mut store = sandbox.store(session);
    let mut queued = message("maybe it ran");
    let accepted = store.accept(&mut queued).expect("accept");
    store.start(&accepted.input_id, None).expect("start");
    drop(store);

    let mut reopened = sandbox.store(session);
    let recovery = reopened.recover(&[]).expect("recover");
    assert!(
        recovery.pending.is_empty(),
        "a started input with no terminal row is not re-injected, got {:?}",
        recovery.pending
    );
    assert_eq!(recovery.sealed_in_doubt, vec![accepted.input_id.clone()]);
    assert_eq!(
        reopened.phase_of(&accepted.input_id).expect("phase"),
        InputPhase::InDoubt
    );

    let again = reopened.recover(&[]).expect("recover again");
    assert!(again.pending.is_empty());
    assert!(
        again.sealed_in_doubt.is_empty(),
        "a second recovery does not reseal an input already in doubt"
    );
    assert_eq!(again.already_in_doubt, vec![accepted.input_id.clone()]);
}

#[test]
fn durable_input_legacy_baseline_is_imported_once_with_stable_ids() {
    let _guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    sandbox.set_home();
    let session = "ses_durable_input_baseline";

    crate::soft_interrupt_store::overwrite_durable(session, &[message_with_client("from the old build", "old-1")])
        .expect("seed the legacy file");

    let mut store = sandbox.store(session);
    let first = store.recover(&[]).expect("recover");
    assert_eq!(first.imported_from_legacy, 1, "the baseline imports once");
    assert_eq!(first.pending.len(), 1);
    assert_eq!(first.pending[0].client_id.as_deref(), Some("old-1"));
    let imported_id = first.pending[0].input_id.clone().expect("an input id");
    drop(store);

    let mut reopened = sandbox.store(session);
    let second = reopened.recover(&[]).expect("recover again");
    assert_eq!(second.imported_from_legacy, 0, "the baseline is never re-imported");
    assert_eq!(second.pending.len(), 1);
    assert_eq!(
        second.pending[0].input_id.as_deref(),
        Some(imported_id.as_str()),
        "the deterministic mapping keeps the same id"
    );
}
