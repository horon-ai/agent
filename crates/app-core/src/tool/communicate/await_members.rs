//! `swarm await_members`: watch swarm members and bring back their reports.

use super::{
    CommunicateInput, REQUEST_ID, default_await_target_statuses, ensure_success, fetch_awaited_member_reports,
    format_awaited_members_with_reports, send_request_with_timeout,
};
use crate::background::TaskResult;
use crate::protocol::{Request, ServerEvent};
use crate::tool::wake_note::{completion, standalone_process};
use crate::tool::{ToolContext, ToolOutput};
use anyhow::Result;
use std::time::Duration;

/// Watch the named members, or the whole swarm.
///
/// Public member waits are asynchronous: agents must not park an entire turn
/// waiting on a worker or a long-lived socket. The daemon delivers the result to
/// the sessions it holds. It holds none for a run or a repl, so there the wait is
/// a background task of this process, which delivers it the same way.
pub(super) async fn execute(params: CommunicateInput, ctx: ToolContext) -> Result<ToolOutput> {
    let mut session_ids = params.session_ids.into_iter().flatten().collect::<Vec<_>>();
    if let Some(target_session) = params.target_session
        && !session_ids.contains(&target_session)
    {
        session_ids.push(target_session);
    }
    let timeout_secs = super::timeout_secs_from_minutes(params.timeout_minutes);
    let blocking_was_requested = params.background == Some(false);
    let standalone = standalone_process();
    let notify = params.notify.unwrap_or(true);
    let wake = params.wake.unwrap_or(true);
    let request = Request::CommAwaitMembers {
        id: REQUEST_ID,
        session_id: ctx.session_id.clone(),
        target_status: params.target_status.unwrap_or_else(default_await_target_statuses),
        session_ids,
        mode: params.mode,
        timeout_secs: Some(timeout_secs),
        background: !standalone,
        notify,
        wake,
    };

    // The daemon answers a background wait at once with a snapshot; only a
    // blocking one needs a socket that stays open for all of it.
    if !standalone {
        return watch(&ctx, request, Duration::from_secs(30), blocking_was_requested).await;
    }
    let socket_timeout = Duration::from_secs(timeout_secs.saturating_add(30));
    if blocking_was_requested {
        return watch(&ctx, request, socket_timeout, true).await;
    }
    let session_id = ctx.session_id.clone();
    let info = crate::background::global()
        .spawn_with_notify(
            "swarm",
            Some("await_members".to_string()),
            &session_id,
            notify,
            wake,
            move |output_path| async move {
                let (text, result) = match watch(&ctx, request, socket_timeout, false).await {
                    Ok(reports) => (reports.output, TaskResult::completed(Some(0))),
                    Err(error) => (format!("{error:#}"), TaskResult::failed(None, format!("{error:#}"))),
                };
                tokio::fs::write(&output_path, text).await?;
                Ok(result)
            },
        )
        .await?;
    Ok(ToolOutput::new(format!(
        "Waiting for the swarm members in the background, as task {}. {}",
        info.task_id,
        completion(notify, wake)
    )))
}

/// Send the wait to the daemon and render what it answers: the members' reports,
/// or the snapshot of a wait the daemon goes on with by itself.
async fn watch(
    ctx: &ToolContext,
    request: Request,
    socket_timeout: Duration,
    blocking_was_requested: bool,
) -> Result<ToolOutput> {
    match send_request_with_timeout(request, Some(socket_timeout)).await {
        Ok(ServerEvent::CommAwaitMembersResponse {
            completed,
            members,
            summary,
            background_started,
            ..
        }) => {
            if background_started {
                let compatibility_note = if blocking_was_requested {
                    "\n\n(Blocking member waits are no longer supported; this wait was started asynchronously.)"
                } else {
                    "\n\n(You can keep working; this wait runs in the background.)"
                };
                return Ok(ToolOutput::new(format!("{summary}{compatibility_note}")));
            }
            let reports = fetch_awaited_member_reports(ctx, &members).await;
            Ok(format_awaited_members_with_reports(
                completed, &summary, &members, &reports,
            ))
        }
        Ok(response) => {
            ensure_success(&response)?;
            Ok(ToolOutput::new("Await completed."))
        }
        Err(e) => Err(anyhow::anyhow!("Failed to await members: {}", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::timeout_secs_from_minutes;

    #[test]
    fn timeout_minutes_clamps_zero_and_prevents_multiplication_overflow() {
        assert_eq!(timeout_secs_from_minutes(None), 3_600);
        assert_eq!(timeout_secs_from_minutes(Some(0)), 60);
        assert_eq!(timeout_secs_from_minutes(Some(u64::MAX)), 86_400);
    }
}
