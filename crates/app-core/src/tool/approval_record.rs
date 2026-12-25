//! The durable side of the approval gate.
//!
//! The gate remembers the request it opened for a decision in memory, and a
//! `horon run` that stopped for approval takes that memory with it. The record
//! written here carries the same decision key, so an answer given afterwards
//! with `horon approvals resolve` reaches the call the next time the session
//! asks for it, in whatever process that is.

use super::{Registry, ToolContext, sdk};
use crate::ambient::{BlockedApproval, BlockedApprovalStore};
use crate::safety::{Decision, SafetySystem};
use serde_json::Value;

impl Registry {
    /// A stable key for the decision a call needs.
    ///
    /// `intent` is a display label the model words anew on every attempt, so a
    /// built-in tool's key leaves it out. An MCP, package or SDK tool may give
    /// that name a meaning of its own, and its key keeps the whole input.
    pub(super) fn approval_key(session_id: &str, tool: &str, input: &Value, ctx: &ToolContext) -> String {
        use std::hash::{Hash, Hasher};
        let mut judged = input.clone();
        if !tool.contains("__")
            && !sdk::custom(session_id, tool)
            && let Some(fields) = judged.as_object_mut()
        {
            fields.remove("intent");
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        judged.to_string().hash(&mut hasher);
        // Bind approval to the exact path, even if it contains non-UTF-8 bytes.
        ctx.working_dir.hash(&mut hasher);
        format!("{session_id}|{tool}|{:x}", hasher.finish())
    }

    /// Write the durable record an external approver resolves against.
    ///
    /// `BlockedApprovalStore` is the same store ambient's `request_permission`
    /// writes to, and `horon-agent approvals resolve` reads. A request queued by
    /// the gate without a record is answerable only by whoever knows its id and
    /// can send `permission_decision` directly.
    ///
    /// `key` is the decision the request stands for, given when the answer may
    /// arrive after this process is gone.
    ///
    /// The record carries a terminal `outcome` so the ambient resume sweep leaves
    /// it alone; see the field comment.
    pub(super) fn record_blocked_approval(ctx: &ToolContext, request_id: &str, key: Option<&str>) {
        let record = BlockedApproval {
            session_id: ctx.session_id.clone(),
            request_id: request_id.to_string(),
            created_at: horon_agent_time::Timestamp::now(),
            tool_call_id: Some(ctx.tool_call_id.clone()),
            approval_key: key.map(str::to_string),
            // `wait: false` - the gate does not block the turn, so there is no
            // waiter pid to lease.
            //
            // A terminal `outcome` keeps the ambient resume sweep's hands off this
            // record. `classify_blocked_approval` (ambient/resume.rs) returns
            // `Idle` for `resumed`, `denied`, `timeout_denied` and `expired`, and
            // treats a recorded approval as `Resume` otherwise - which runs a whole
            // resume turn.
            //
            // `expired` rather than `denied`: the marker says "no runner owns this",
            // not "the user said no". `denied` would be a false claim about a
            // decision, and the CLI's own update rules would not overwrite it.
            //
            // The gate does not need the runner: it reads the decision itself on
            // the retry and applies it there. So this record exists to be resolvable
            // from the CLI and to keep the sweep away from it.
            outcome: Some("expired".to_string()),
            ..BlockedApproval::default()
        };
        if let Err(error) = BlockedApprovalStore::open_default().and_then(|store| store.add(record)) {
            crate::logging::warn(&format!(
                "approval record for request {request_id} could not be created: {error}"
            ));
        }
    }

    /// The newest request an earlier process opened for this decision, unless
    /// its approval was already used.
    pub(super) fn stored_approval_request(key: &str) -> Option<String> {
        let records = match BlockedApprovalStore::open_default().and_then(|store| store.list()) {
            Ok(records) => records,
            Err(error) => {
                crate::logging::warn(&format!("approval records could not be read: {error}"));
                return None;
            }
        };
        records
            .into_iter()
            .filter(|record| record.approval_key.as_deref() == Some(key))
            .max_by_key(|record| record.created_at)
            .map(|record| record.request_id)
    }

    /// The answer to a request the gate opened, if there is one.
    ///
    /// The decision history comes first. An unattended session is closed by the
    /// time a person answers it, and a daemon's sweep may have expired its
    /// request meanwhile; the person's verdict on the record then stands.
    pub(super) fn gate_decision(system: &SafetySystem, request_id: &str) -> Option<Decision> {
        if let Some(decision) = system.decision_for(request_id)
            && !decision.is_unanswered_expiry()
        {
            return Some(decision);
        }
        let record = match BlockedApprovalStore::open_default().and_then(|store| store.get(request_id)) {
            Ok(record) => record?,
            Err(error) => {
                crate::logging::warn(&format!("approval record {request_id} could not be read: {error}"));
                return None;
            }
        };
        let verdict = record.tool_verdicts.into_values().next()?;
        Some(Decision {
            request_id: request_id.to_string(),
            approved: verdict == "human_retry",
            decided_at: horon_agent_time::Timestamp::now(),
            decided_via: verdict,
            message: None,
        })
    }

    /// Use up an approval: it releases one call, in this process or a later one.
    pub(super) fn spend_stored_approval(request_id: &str) -> anyhow::Result<()> {
        let store = BlockedApprovalStore::open_default()?;
        if !store.update_with(request_id, |record| record.approval_key = None)? {
            crate::logging::debug(&format!("approval {request_id} had no record to use up"));
        }
        Ok(())
    }
}
