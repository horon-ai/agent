//! A stricter approval mode for one run, chosen on the command line.
//!
//! The floor is recorded per session and can only raise the mode in force: a
//! deployment that already asks for every call keeps asking, whatever the flag
//! says, and a session with no floor is untouched. The configured and the
//! ACP-chosen modes are combined with the floor by [`stricter`], never replaced.

use crate::config::ApprovalMode;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

static FLOORS: LazyLock<Mutex<HashMap<String, ApprovalMode>>> = LazyLock::new(Default::default);

fn rank(mode: ApprovalMode) -> u8 {
    match mode {
        ApprovalMode::Yolo | ApprovalMode::Off => 0,
        ApprovalMode::Write => 1,
        ApprovalMode::All => 2,
    }
}

/// Require at least `mode` for every call in `session_id`.
pub fn set_floor(session_id: &str, mode: ApprovalMode) {
    FLOORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(session_id.to_owned(), mode);
}

/// Drop any per-session approval floor recorded for `session_id`.
pub fn clear_floor(session_id: &str) {
    FLOORS.lock().unwrap_or_else(PoisonError::into_inner).remove(session_id);
}

/// The stricter of `current` and this session's floor, if it has one.
pub(crate) fn stricter(session_id: &str, current: ApprovalMode) -> ApprovalMode {
    let floor = FLOORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session_id)
        .copied();
    match floor {
        Some(floor) if rank(floor) > rank(current) => floor,
        _ => current,
    }
}

/// Approval receipts scoped to the buffered CLI's current session and task.
type ApprovalReceipts = std::collections::BTreeMap<String, String>;

tokio::task_local! {
    static BUFFERED_APPROVALS: std::cell::RefCell<(String, ApprovalReceipts)>;
}

/// Capture approvals encountered by this run. This does not change how the
/// queue decides, expires or resumes a request.
pub async fn capture_receipts<T>(
    session_id: String,
    run: impl std::future::Future<Output = T>,
) -> (T, ApprovalReceipts) {
    BUFFERED_APPROVALS
        .scope(std::cell::RefCell::new((session_id, ApprovalReceipts::new())), async {
            let result = run.await;
            let receipts = BUFFERED_APPROVALS.with(|active| std::mem::take(&mut active.borrow_mut().1));
            (result, receipts)
        })
        .await
}

/// Blocking turn loops observe the tool error on the original caller's task.
pub(crate) fn record_receipt(session_id: &str, tool: &str, error: &anyhow::Error) {
    let Some(approval) = error.downcast_ref::<super::QueuedToolApproval>() else {
        return;
    };
    if BUFFERED_APPROVALS
        .try_with(|active| {
            let mut active = active.borrow_mut();
            if active.0 == session_id {
                active.1.insert(approval.request_id.clone(), tool.to_owned());
            }
        })
        .is_err()
    {
        // Interactive and streaming runs do not capture buffered receipts.
        crate::logging::debug("no buffered approval receipt collector for this turn");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_floor_raises_a_permissive_mode_for_its_own_session_only() {
        set_floor("run-approval-a", ApprovalMode::Write);
        assert_eq!(stricter("run-approval-a", ApprovalMode::Yolo), ApprovalMode::Write);
        assert_eq!(stricter("run-approval-a", ApprovalMode::Off), ApprovalMode::Write);
        assert_eq!(stricter("run-approval-b", ApprovalMode::Yolo), ApprovalMode::Yolo);
    }

    #[test]
    fn a_floor_never_weakens_a_stricter_mode() {
        set_floor("run-approval-c", ApprovalMode::Write);
        assert_eq!(stricter("run-approval-c", ApprovalMode::All), ApprovalMode::All);
        assert_eq!(stricter("run-approval-c", ApprovalMode::Write), ApprovalMode::Write);
    }
}
