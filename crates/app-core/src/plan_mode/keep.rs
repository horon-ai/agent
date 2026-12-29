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
    if crate::tool::session_is_memory_only(session_id) {
        return;
    }
    if let Err(error) = write(session_id) {
        crate::logging::warn(&format!("plan mode of session {session_id} is not on disk: {error:#}"));
    }
}

/// Follow a change of state in a record that `/plan on` started.
pub(super) fn update(session_id: &str) {
    if path(session_id).is_ok_and(|path| path.exists()) {
        save(session_id);
    }
}

/// Take up the recorded plan mode of a session this process does not know.
///
/// A record that cannot be read keeps the session read-only: the user turned
/// plan mode on, and `/plan off` still ends it.
pub(crate) fn restore(session_id: &str) {
    let Ok(path) = path(session_id) else { return };
    if state_for(session_id) != PlanState::Off || !path.exists() || !crate::config::config().tools.plan_mode {
        return;
    }
    let mut state = PlanState::Planning;
    match crate::storage::read_json::<Kept>(&path) {
        Ok(kept) => {
            state = PlanState::parse(&kept.state).unwrap_or(state);
            let id = session_id.to_string();
            if let Some(plan) = kept.pending {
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
    {
        observe_decision(&plan.request_id, decision.approved);
    }
}
