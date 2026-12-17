//! An in-process self summary, scoped to one validated tool invocation.
//!
//! Request parameters cannot mint this snapshot. The owning Agent supplies
//! its own transcript before dispatch, and cross-session RPCs keep their
//! existing membership and scope checks.

use crate::protocol::ToolCallSummary;
use crate::session::Session;
use crate::tool::{Registry, ToolContext, ToolExecutionMode, ToolOutput};

pub(crate) struct OwnSwarmSummary {
    session_id: String,
    calls: Vec<ToolCallSummary>,
}

tokio::task_local! {
    static SUMMARY: OwnSwarmSummary;
}

impl OwnSwarmSummary {
    pub(crate) fn capture(session: &Session, name: &str, input: &serde_json::Value) -> Option<Self> {
        // Leave all other tool calls (including calls for other sessions)
        // on the existing path without reading or cloning the transcript.
        if name != "swarm" || input.get("action")?.as_str()? != "summary" {
            return None;
        }
        let target = input
            .get("target_session")
            .and_then(serde_json::Value::as_str)
            .or_else(|| input.get("to_session").and_then(serde_json::Value::as_str))?;
        if target != session.id && target != "current" {
            return None;
        }
        let limit = input
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(10)
            .min(100) as usize;
        Some(Self {
            session_id: session.id.clone(),
            calls: crate::session::summarize_tool_calls(session, limit),
        })
    }
}

pub(crate) async fn execute(
    registry: &Registry,
    name: &str,
    input: serde_json::Value,
    ctx: ToolContext,
    own: Option<OwnSwarmSummary>,
) -> anyhow::Result<ToolOutput> {
    let invocation = registry.execute(name, input, ctx);
    if let Some(own) = own {
        SUMMARY.scope(own, invocation).await
    } else {
        invocation.await
    }
}

pub(super) fn current(ctx: &ToolContext, target: &str, limit: Option<usize>) -> Option<ToolOutput> {
    if ctx.execution_mode != ToolExecutionMode::AgentTurn || (target != ctx.session_id && target != "current") {
        return None;
    }
    match SUMMARY.try_with(|own| {
        (own.session_id == ctx.session_id).then(|| {
            let offset = own.calls.len().saturating_sub(limit.unwrap_or(10));
            let output = crate::protocol::format_comm_tool_summary(&ctx.session_id, &own.calls[offset..]);
            ToolOutput::new(output)
        })
    }) {
        Ok(output) => output,
        Err(error) => {
            // A call that did not originate from the owning dispatch has no
            // local snapshot; leave it on the existing RPC path.
            crate::logging::debug(&format!("No in-process swarm summary scope: {error}"));
            None
        }
    }
}
