//! Which call an approval request is about, and what that call is asked to do.
//!
//! A client pairs `approval_pending` with its transcript by call id. A call that
//! `toolbox`, `codemode`, `batch` or `eval` makes has no transcript entry, so the
//! event names the entry it runs inside and carries the argument itself.

use super::{ToolContext, ToolRejected};
use serde_json::Value;

/// Characters of a summary; a longer one ends with the count it left out.
const MAX_SUMMARY_CHARS: usize = 2000;

/// Arguments that say on their own what a call does, most specific first.
/// Any other call is described by all of its arguments.
const TELLING_KEYS: [&str; 6] = ["command", "file_path", "path", "pattern", "query", "url"];

/// What an `approval_pending` event says about the call that waits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ApprovalSubject {
    /// The transcript's call: the gated one, or the outermost one it runs in.
    pub(crate) tool_call_id: Option<String>,
    /// Set when that call's arguments do not say what is asked.
    pub(crate) summary: Option<String>,
}

impl ApprovalSubject {
    pub(crate) fn of(ctx: &ToolContext, input: &Value) -> Self {
        let shown = ctx.transcript_call_id();
        Self {
            tool_call_id: (!shown.is_empty()).then(|| shown.to_string()),
            summary: (shown != ctx.tool_call_id).then(|| {
                let told = TELLING_KEYS
                    .iter()
                    .find_map(|key| input.get(key)?.as_str())
                    .filter(|text| !text.trim().is_empty());
                match told {
                    Some(text) => bounded(text),
                    None => bounded(&input.to_string()),
                }
            }),
        }
    }

    /// A request the model words itself: `description` is what it asks for.
    pub(super) fn described(ctx: &ToolContext, description: &str) -> Self {
        Self {
            summary: Some(bounded(description)),
            ..Self::of(ctx, &Value::Null)
        }
    }
}

/// `text` without its secrets, and no longer than a prompt can show.
fn bounded(text: &str) -> String {
    // Redacted before it is cut, so a cut never leaves part of a secret behind.
    let text = crate::message::redact_secrets(text);
    match text.char_indices().nth(MAX_SUMMARY_CHARS) {
        Some((cut, _)) => format!("{}… (+{} characters)", &text[..cut], text[cut..].chars().count()),
        None => text,
    }
}

/// Typed context for a refused tool call that has an actual queued request.
#[derive(Debug)]
pub(crate) struct QueuedToolApproval {
    pub(crate) request_id: String,
    /// The tool that asks, which a call made through `toolbox` does not name.
    pub(crate) tool: String,
    pub(crate) subject: ApprovalSubject,
    message: String,
}

impl std::fmt::Display for QueuedToolApproval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub(super) fn queued_tool_approval(
    resolved_name: &str,
    reason: &str,
    request_id: String,
    subject: ApprovalSubject,
) -> anyhow::Error {
    let message = format!(
        "Tool '{resolved_name}' needs approval before it runs: {reason}. Request {request_id} \
         is queued; answer it through the approval surface. Nothing was executed."
    );
    anyhow::Error::new(ToolRejected(message.clone())).context(QueuedToolApproval {
        request_id,
        tool: resolved_name.to_string(),
        subject,
        message,
    })
}
