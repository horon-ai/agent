//! A steer's and a withdraw's answers: what an accepted request settles, and
//! what a refusal carries back to the client.
//!
//! Nothing here talks to a daemon: the SDK call is one request in the caller,
//! and what it feeds into — the id the client settles, and the sentence it
//! shows when the harness refused — is what these tests pin.

use horon_agent_sdk::{Error, ErrorKind};

use super::steer::{answer, withdrawn};
use super::{Incoming, WithdrawPurpose};

#[test]
fn an_accepted_steer_echoes_its_id_and_tracking() {
    assert_eq!(
        answer(Ok(()), "steer-3", true),
        Incoming::Steered {
            id: "steer-3".to_string(),
            tracked: true,
        }
    );
    assert_eq!(
        answer(Ok(()), "steer-4", false),
        Incoming::Steered {
            id: "steer-4".to_string(),
            tracked: false,
        },
        "a daemon without ids is still answered, untracked"
    );
}

#[test]
fn a_refused_steer_carries_the_id_and_the_reason() {
    let error = Error::new(ErrorKind::Timeout, "the harness did not answer");
    assert_eq!(
        answer(Err(error), "steer-1", true),
        Incoming::SteerFailed {
            id: "steer-1".to_string(),
            message: "could not send the message into the turn: timeout: the harness did not answer".to_string(),
            lost: false,
        }
    );
}

#[test]
fn a_steer_lost_with_the_connection_is_marked_lost() {
    let error = Error::new(ErrorKind::Disconnected, "the socket closed");
    match answer(Err(error), "steer-2", true) {
        Incoming::SteerFailed { id, lost, .. } => {
            assert_eq!(id, "steer-2");
            assert!(lost, "a closed connection was reported as a refusal");
        }
        other => panic!("expected a failed steer, got {other:?}"),
    }
}

#[test]
fn a_withdraw_reports_what_the_daemon_took_back() {
    let answer = withdrawn(
        Ok((vec!["steer-1".to_string()], vec!["steer-2".to_string()])),
        vec!["steer-1".to_string(), "steer-2".to_string()],
        WithdrawPurpose::Resend,
    );
    assert_eq!(
        answer,
        Incoming::Withdrawn {
            cancelled: vec!["steer-1".to_string()],
            not_queued: vec!["steer-2".to_string()],
            purpose: WithdrawPurpose::Resend,
        }
    );
}

#[test]
fn a_failed_withdraw_names_every_id_it_asked_for() {
    let error = Error::new(ErrorKind::Timeout, "the harness did not answer");
    assert_eq!(
        withdrawn(Err(error), vec!["steer-1".to_string()], WithdrawPurpose::Editor),
        Incoming::WithdrawFailed {
            ids: vec!["steer-1".to_string()],
            purpose: WithdrawPurpose::Editor,
            message: "could not take back the queued messages: timeout: the harness did not answer".to_string(),
        }
    );
}
