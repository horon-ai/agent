//! The binding a run row carries: what the row states, which publish it lets
//! land by rename, and what a reload reads back from either copy.

use super::*;

use horon_agent_base::durable_runtime::{Binding, DurableRuntimeStore, JournalOptions, RunStopped, StopCause};

fn home() -> std::path::PathBuf {
    horon_agent_base::storage::horon_agent_dir().expect("the sandbox home resolves")
}

fn journal_root() -> std::path::PathBuf {
    home().join(horon_agent_base::durable_runtime::JOURNAL_DIR_NAME)
}

fn journal_path(session_id: &str) -> std::path::PathBuf {
    journal_root()
        .join(session_id)
        .join(horon_agent_base::durable_runtime::JOURNAL_FILE_NAME)
}

fn mirror_path(session_id: &str) -> std::path::PathBuf {
    home().join("sessions").join(session_id).join("local-runtime.json")
}

fn mirror(session_id: &str) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(mirror_path(session_id)).expect("the mirror exists"))
        .expect("the mirror parses")
}

fn mirror_rev(session_id: &str) -> u64 {
    mirror(session_id)["rev"].as_u64().expect("the mirror states a rev")
}

/// The four end-of-run states resolve to the copy that holds the higher
/// version, and a session no copy describes falls back to its defaults.
#[tokio::test]
async fn end_of_run_crash_states_load_the_higher_version() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    for state in [State::Both, State::RowOnly, State::MirrorOnly, State::Neither] {
        let id = state.id();
        let mut session = Session::create_with_id(id.to_string(), None, None);
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "prompt".into(),
                cache_control: None,
            }],
        );
        session.save().expect("the session saves");
        let live = session.status.clone();
        let live_mirror = std::fs::read(mirror_path(id)).expect("the live mirror exists");
        session.mark_closed();
        session.save().expect("the close saves");
        let closed = session.status.clone();
        let closed_rev = mirror_rev(id);
        drop(session);

        // The stop row states the closed binding at the version the close wrote,
        // and the journal takes it only for a run it saw start.
        let run_id = Agent::mint_run_id();
        let closed_binding = Some(Binding::new(closed_rev, SessionStatus::Closed));
        let stopped = RunStopped::with_binding(StopCause::Completed, None, closed_binding);
        let mut store = DurableRuntimeStore::open_in_with(
            &journal_root(),
            id,
            JournalOptions {
                limits: Default::default(),
                hooks: None,
            },
        )
        .expect("the journal opens");
        store
            .append(&run_id, Payload::RunStarted(RunStarted::with_binding(None, None)))
            .expect("the start row lands");
        store
            .append(&run_id, Payload::RunStopped(stopped))
            .expect("the stop row lands");
        drop(store);

        match state {
            State::Both => {}
            State::RowOnly => std::fs::remove_file(mirror_path(id)).expect("the mirror is removable"),
            State::MirrorOnly => {
                std::fs::write(mirror_path(id), &live_mirror).expect("the older mirror is restored");
                std::fs::remove_file(journal_path(id)).expect("the journal is removable");
            }
            State::Neither => {
                std::fs::remove_file(journal_path(id)).expect("the journal is removable");
                std::fs::remove_file(mirror_path(id)).expect("the mirror is removable");
            }
        }

        let reloaded = Session::load(id).expect("the session loads");
        let expected = if matches!(state, State::MirrorOnly | State::Neither) {
            live.clone()
        } else {
            closed.clone()
        };
        assert_eq!(reloaded.status, expected, "{state:?} reads the newer copy");
    }
}

#[derive(Clone, Copy, Debug)]
enum State {
    Both,
    RowOnly,
    MirrorOnly,
    Neither,
}

impl State {
    fn id(self) -> &'static str {
        match self {
            State::Both => "binding_both_copies",
            State::RowOnly => "binding_row_only",
            State::MirrorOnly => "binding_mirror_only",
            State::Neither => "binding_neither",
        }
    }
}

/// A row is flushed under its journal's lock, and one session's disk must not
/// hold up another session's turn.
#[tokio::test]
async fn a_row_waits_only_for_rows_of_its_own_session() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    let row = || Payload::RunStarted(RunStarted::with_binding(None, None));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let slow = dispatch_run_row("row_slow", &Agent::mint_run_id(), row(), move || {
        held.recv().expect("the test releases it");
    });
    let quick = dispatch_run_row("row_quick", &Agent::mint_run_id(), row(), || {});
    assert!(quick.landed());
    release.send(()).expect("the slow row waits");
    assert!(slow.landed());
}
