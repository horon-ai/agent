//! Cancelling queued soft interrupts by the ids their client gave them.

use super::*;

pub(super) async fn cancel_soft_interrupts_by_id(
    id: u64,
    session_id: &str,
    client_ids: &[String],
    session_control: &SessionControlHandle,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    // The journal records the cancellation before the queue forgets the
    // message, so a restart cannot resurrect an interrupt the user cancelled.
    let (durable_cancelled, _durable_not_live) =
        crate::durable_input_runtime::cancel_by_client_ids(session_id, client_ids.to_vec()).await;
    // Every requested id leaves the live queue, including the ones the journal
    // just cancelled: a queued copy left behind would be drained into the next
    // turn, refused by the journal, and carried as a dead in-flight entry.
    let (memory_cancelled, memory_missing) = session_control.cancel_soft_interrupts_by_id(client_ids);
    let mut cancelled: Vec<String> = durable_cancelled;
    for client_id in memory_cancelled {
        if !cancelled.contains(&client_id) {
            cancelled.push(client_id);
        }
    }
    let mut not_queued: Vec<String> = memory_missing
        .into_iter()
        .filter(|client_id| !cancelled.contains(client_id))
        .collect();
    // An interrupt sent while no live queue was reachable is parked on disk
    // until the session restores it. It is just as cancellable.
    if !not_queued.is_empty() {
        match crate::soft_interrupt_store::remove_by_client_ids(session_id, &not_queued) {
            Ok(removed) if !removed.is_empty() => {
                not_queued.retain(|id| !removed.contains(id));
                for client_id in removed {
                    if !cancelled.contains(&client_id) {
                        cancelled.push(client_id);
                    }
                }
            }
            Ok(_) => {}
            Err(err) => crate::logging::warn(&format!(
                "SERVER_SOFT_INTERRUPT_CANCEL_BY_ID_PERSISTED_FAILED id={} session={} error={}",
                id, session_id, err
            )),
        }
    }
    cancelled.sort();
    let event = ServerEvent::SoftInterruptsCancelled {
        id,
        cancelled,
        not_queued,
    };
    if client_event_tx.send(event).is_err() {
        // The client left before the answer; the cancellation itself is done.
        crate::logging::debug(&format!(
            "SERVER_SOFT_INTERRUPT_CANCEL_BY_ID_UNREPORTED id={id} session={session_id}"
        ));
    }
}

#[cfg(test)]
#[path = "client_lifecycle_soft_interrupt_cancel_tests.rs"]
mod tests;
