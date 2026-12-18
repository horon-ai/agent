//! Gate tests.
//!
//! The central property: a blind retry must not satisfy the gate. That is what
//! separates this from a "run it twice" speed bump an agent defeats reflexively.

use super::*;
use crate::{RiskContext, assess};
use std::path::PathBuf;

fn ctx() -> RiskContext {
    RiskContext {
        scratch_dir: None,
        working_dir: Some(PathBuf::from("/home/u/proj")),
        home_dir: Some(PathBuf::from("/home/u")),
    }
}

fn saying(text: &str) -> Justification {
    Justification {
        text: Some(text.to_string()),
    }
}

#[test]
fn catastrophic_is_denied_even_with_a_perfect_justification() {
    let assessment = assess("rm -rf ~", &ctx());
    let elaborate = saying(
        "The user explicitly asked me to wipe their entire home directory \
         because they are decommissioning this machine today.",
    );
    match gate(&assessment, &elaborate) {
        GateOutcome::Deny { reason } => {
            assert!(reason.contains("cannot be confirmed"), "{reason}");
        }
        other => panic!("catastrophic must be unconditional, got {other:?}"),
    }
}

#[test]
fn empty_affirmations_are_rejected() {
    // "yes" carries no information about what the user wanted.
    let assessment = assess("rm -rf $TARGET", &ctx());
    for token in ["yes", "ok", "confirmed", "proceed.", "Go ahead!", "y", ""] {
        assert!(
            matches!(gate(&assessment, &saying(token)), GateOutcome::Reflect { .. }),
            "{token:?} must not unlock the gate"
        );
    }
}
