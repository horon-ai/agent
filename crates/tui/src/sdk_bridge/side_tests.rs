//! The side question's bridge half: the order that makes a fork safe, the way
//! the child's events become the overlay's answer, and the answer that is read
//! back rather than trusted to the stream.
//!
//! Nothing here connects to a daemon. The steps that would are one SDK call
//! each; what these tests pin is the order they must run in and what a frame of
//! the child's stream means. The daemon's own test owns the claim that the
//! stored child is read-only.

use super::Incoming;
use super::side::{Effect, Preview, observe};
use horon_agent_sdk::api::ApiEvent;

#[test]
fn a_parked_approval_is_refused_rather_than_granted() {
    let mut preview = Preview::default();
    let request = ApiEvent::PermissionRequest {
        session_id: "child".to_string(),
        request_id: "req-1".to_string(),
        tool_name: "read".to_string(),
        description: "read a restricted path".to_string(),
    };
    let (effects, _) = observe(&request, 7, "child", &mut preview);
    assert_eq!(effects[0], Effect::Deny("req-1".to_string()));
    assert!(
        matches!(&effects[1], Effect::Send(Incoming::SideNotice { line, .. }) if line.contains("read")),
        "the refusal did not say what was refused: {effects:?}"
    );

    let pending = ApiEvent::ApprovalPending {
        session_id: "child".to_string(),
        request_id: "req-2".to_string(),
        action: "write a file".to_string(),
        expires_at: None,
        tool_call_id: None,
        summary: None,
        message_pending: false,
    };
    let (effects, _) = observe(&pending, 7, "child", &mut preview);
    assert_eq!(effects[0], Effect::Deny("req-2".to_string()));
}
