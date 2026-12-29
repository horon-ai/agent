//! Plan mode on disk, so a restarted server does not open a session for writes.
//!
//! `/plan on` starts the record of a session and `/plan off` removes it. In
//! between every change of state is written to it, with the plan that waits for
//! an answer and the one that was approved. `horon run --plan` starts none: its
//! plan mode belongs to that run.

use super::{PlanState, SubmittedPlan, approved_plan, approved_plans, observe_decision, pending_plan, pending_plans};
use super::{state_for, states};
use anyhow::Result;
use horon_agent_session_store::SessionId;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::PoisonError;

#[derive(Serialize, Deserialize)]
struct Kept {
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<SubmittedPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved: Option<String>,
}

fn path(session_id: &str) -> Result<PathBuf> {
    SessionId::parse(session_id)?;
    Ok(crate::storage::horon_agent_dir()?
        .join("plan-mode")
        .join(format!("{session_id}.json")))
}

fn write(session_id: &str) -> Result<()> {
    let path = path(session_id)?;
    let state = state_for(session_id);
    if state != PlanState::Off {
        let kept = Kept {
            state: state.as_str().to_string(),
            pending: pending_plan(session_id),
            approved: approved_plan(session_id),
        };
        return crate::storage::write_json(&path, &kept);
    }
    for file in [path.with_extension("bak"), path] {
        match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Record the session's plan mode as it stands after a `/plan` command.
pub fn save(session_id: &str) {
    if crate::tool::session_is_memory_only(session_id) || super::is_run_scoped(session_id) {
        return;
    }
    if let Err(error) = write(session_id) {
        crate::logging::warn(&format!("plan mode of session {session_id} is not on disk: {error:#}"));
    }
}

/// Follow a change of state in a record that `/plan on` started.
pub(super) fn update(session_id: &str) {
    if crate::tool::session_is_memory_only(session_id) || super::is_run_scoped(session_id) {
        return;
    }
    if path(session_id).is_ok_and(|path| path.exists() || path.with_extension("bak").exists()) {
        save(session_id);
    }
}

fn parent_is_read_only(parent_id: &str) -> bool {
    let live = state_for(parent_id);
    if live != PlanState::Off {
        return live.is_read_only();
    }
    let Ok(path) = path(parent_id) else {
        return false;
    };
    let backup = path.with_extension("bak");
    let source = if path.exists() {
        path
    } else if backup.exists() {
        backup
    } else {
        return false;
    };
    match crate::storage::read_json::<Kept>(&source) {
        Ok(kept) => match PlanState::parse(&kept.state) {
            Some(PlanState::Approved) => false,
            Some(PlanState::PendingApproval) => !kept.pending.as_ref().is_some_and(|plan| {
                crate::tool::ambient::shared_safety_system()
                    .decision_for(&plan.request_id)
                    .is_some_and(|decision| !decision.is_unanswered_expiry() && decision.approved)
            }),
            Some(PlanState::Planning) | Some(PlanState::Off) | None => true,
        },
        Err(error) => {
            crate::logging::warn(&format!("plan mode of session {parent_id} is unreadable: {error:#}"));
            true
        }
    }
}

/// A session branched off one that only plans may not write either. A plan that
/// waits for an answer stays with the parent, whose user is asked.
///
/// The record is written directly to disk rather than inserted into the live
/// in-memory map, so unattached branches do not leak process-global state and
/// attaching an agent restores `Planning` through [`restore`].
pub(crate) fn inherit(parent_id: &str, child_id: &str) {
    if !crate::config::config().tools.plan_mode
        || super::is_run_scoped(parent_id)
        || crate::tool::session_is_memory_only(child_id)
    {
        return;
    }
    if !parent_is_read_only(parent_id) {
        return;
    }
    let kept = Kept {
        state: PlanState::Planning.as_str().to_string(),
        pending: None,
        approved: None,
    };
    if let Err(error) = path(child_id).and_then(|path| crate::storage::write_json(&path, &kept)) {
        crate::logging::warn(&format!("plan mode of session {child_id} is not on disk: {error:#}"));
    }
}

/// Take up the recorded plan mode of a session this process does not know.
///
/// A record that cannot be read keeps the session read-only: the user turned
/// plan mode on, and `/plan off` still ends it.
pub(crate) fn restore(session_id: &str) {
    if !crate::config::config().tools.plan_mode
        || crate::tool::session_is_memory_only(session_id)
        || state_for(session_id) != PlanState::Off
    {
        return;
    }
    let Ok(path) = path(session_id) else { return };
    let backup = path.with_extension("bak");
    let source = if path.exists() {
        path
    } else if backup.exists() {
        backup
    } else {
        return;
    };
    let mut state = PlanState::Planning;
    match crate::storage::read_json::<Kept>(&source) {
        Ok(kept) => {
            state = match PlanState::parse(&kept.state) {
                // A persisted record exists only while plan mode is active;
                // never open writes on an unexpected "off" or deadlock on a
                // pending-approval record missing its pending plan.
                Some(PlanState::Off) | None => PlanState::Planning,
                Some(PlanState::PendingApproval) if kept.pending.is_none() => PlanState::Planning,
                Some(valid) => valid,
            };
            let id = session_id.to_string();
            if state == PlanState::PendingApproval
                && let Some(plan) = kept.pending
            {
                pending_plans()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(id.clone(), plan);
            }
            if let Some(text) = kept.approved {
                approved_plans()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(id, text);
            }
        }
        Err(error) => crate::logging::warn(&format!("plan mode of session {session_id} is unreadable: {error:#}")),
    }
    states()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(session_id.to_string(), state);
    // The request may have been answered while no server ran.
    if let Some(plan) = pending_plan(session_id)
        && let Some(decision) = crate::tool::ambient::shared_safety_system().decision_for(&plan.request_id)
        && !decision.is_unanswered_expiry()
    {
        observe_decision(&plan.request_id, decision.approved);
    }
}
