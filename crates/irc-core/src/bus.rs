//! The mailbox bus: send, wait, inbox, dedup, rate/loop guards, and reply
//! obligation tracking.

use crate::mailbox::{State, Waiter};
use crate::message::{
    AgentId, Deliver, DeliverResult, Directory, Endpoint, IrcError, IrcLimits, IrcMessage, IrcStats, MessageId,
    Outcome, Receipt, SendReport, SendRequest, Unanswered, WaitFilter, WaitOutcome,
};
use futures::stream::{self, StreamExt};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

/// How often a parked wait re-checks whether it can still be answered.
const RECHECK: Duration = Duration::from_millis(500);
/// Maximum preview characters passed to external-session consent prompts.
const PREVIEW_MAX_CHARS: usize = 160;

/// Process-local bus shared by every session in one daemon.
pub struct IrcBus {
    limits: IrcLimits,
    directory: Arc<dyn Directory>,
    deliver: Arc<dyn Deliver>,
    state: Mutex<State>,
    counter: AtomicU64,
    waiter_counter: AtomicU64,
}

impl IrcBus {
    pub fn new(limits: IrcLimits, directory: Arc<dyn Directory>, deliver: Arc<dyn Deliver>) -> Arc<Self> {
        Arc::new(Self {
            limits,
            directory,
            deliver,
            state: Mutex::new(State::new()),
            counter: AtomicU64::new(0),
            waiter_counter: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn next_id(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Fire-and-forget delivery to one target or, with `to = "all"`, to a broadcast set.
    pub async fn send(&self, req: SendRequest) -> Result<SendReport, IrcError> {
        let trimmed_len = req.body.trim().len();
        if trimmed_len == 0 {
            return Err(IrcError::EmptyBody);
        }
        if trimmed_len > self.limits.max_body_bytes {
            return Err(IrcError::BodyTooLarge {
                bytes: trimmed_len,
                max: self.limits.max_body_bytes,
            });
        }
        let is_broadcast = req.to.strip_prefix("agent://").unwrap_or(&req.to) == "all";
        if is_broadcast {
            return self.send_broadcast(req).await;
        }
        self.send_direct(req).await
    }

    async fn send_direct(&self, req: SendRequest) -> Result<SendReport, IrcError> {
        let to = req.to.strip_prefix("agent://").unwrap_or(&req.to);
        let body = req.body.trim();
        if self.limits.max_auto_turns > 0 && req.hop > self.limits.max_auto_turns {
            let mut state = self.lock();
            state.stats.loop_blocked += 1;
            return Err(IrcError::LoopLimitReached {
                to: to.to_string(),
                hop: req.hop,
                max_hops: self.limits.max_auto_turns,
            });
        }

        // Fast idempotency check before resolving/authorizing on retries carrying a nonce.
        if let Some(nonce) = req.nonce.as_deref() {
            let mut state = self.lock();
            if let Some(cached) = state.find_nonce(req.from.as_ref(), nonce) {
                state.stats.deduplicated += 1;
                return Ok(cached);
            }
        }

        let target = self
            .directory
            .resolve(req.from.as_ref(), to)
            .await
            .map_err(IrcError::Directory)?;
        if target.id == req.from {
            return Err(IrcError::SelfSend);
        }
        if target.external {
            let preview = preview_snippet(body, PREVIEW_MAX_CHARS);
            self.directory
                .authorize(req.from.as_ref(), &target, &preview)
                .await
                .map_err(|error| IrcError::Unauthorized {
                    to: target.id.to_string(),
                    reason: error.to_string(),
                })?;
        }

        let sender_meta = self.directory.sender_meta(req.from.as_ref());
        let id = MessageId(self.next_id());
        let seq = self.next_id();
        let ts_ms = now_ms();
        let message = IrcMessage {
            id,
            seq,
            from: req.from,
            to: Arc::clone(&target.id),
            from_handle: sender_meta.handle,
            from_workspace: sender_meta.workspace,
            body: Arc::from(body),
            ts_ms,
            reply_to: req.reply_to,
            broadcast: false,
            progress: req.progress,
            wake_relay: req.wake_relay,
            external: target.external,
            hop: req.hop,
        };

        // Single-lock fast path: check nonce/rate, count stats, and attempt direct
        // waiter handoff + mark recording all under one mutex acquisition.
        let fast_report = {
            let mut state = self.lock();
            if let Some(nonce) = req.nonce.as_deref()
                && let Some(cached) = state.find_nonce(message.from.as_ref(), nonce)
            {
                state.stats.deduplicated += 1;
                return Ok(cached);
            }
            if !state.allow_pair_send(
                &message.from,
                &target.id,
                self.limits.peer_rate_limit,
                self.limits.peer_rate_window,
            ) {
                state.stats.rate_limited += 1;
                return Err(IrcError::RateLimited {
                    to: target.id.to_string(),
                    limit: self.limits.peer_rate_limit,
                    window_secs: self.limits.peer_rate_window.as_secs(),
                });
            }
            state.stats.body_allocations += 1;
            state.stats.sent += 1;
            if state.deliver_to_waiter(&message) {
                state.record_delivery_marks(&message, &target.id);
                let report = SendReport {
                    message_id: id,
                    receipts: vec![Receipt {
                        to: Arc::clone(&target.id),
                        outcome: Outcome::Injected,
                    }],
                };
                if let Some(nonce) = req.nonce.as_deref() {
                    state.record_nonce(&message.from, nonce, &report);
                }
                Some(report)
            } else {
                None
            }
        };

        if let Some(report) = fast_report {
            return Ok(report);
        }

        let from_parent = target.parent.as_ref().is_some_and(|parent| *parent == message.from);
        let outcome = match self.deliver.deliver(&target, &message, from_parent).await {
            DeliverResult::Injected => Outcome::Injected,
            DeliverResult::Woken => Outcome::Woken,
            DeliverResult::Unavailable(reason) => {
                self.forget(target.id.as_ref());
                Outcome::Failed(reason)
            }
            DeliverResult::Errored(reason) => {
                let mut state = self.lock();
                // A receiver may have registered while this delivery was in
                // flight. Waiters come first, so hand the message over instead
                // of parking it in a mailbox that nobody polls.
                if state.deliver_to_waiter(&message) {
                    state.record_delivery_marks(&message, &target.id);
                    let report = SendReport {
                        message_id: id,
                        receipts: vec![Receipt {
                            to: Arc::clone(&target.id),
                            outcome: Outcome::Injected,
                        }],
                    };
                    if let Some(nonce) = req.nonce.as_deref() {
                        state.record_nonce(&message.from, nonce, &report);
                    }
                    return Ok(report);
                }
                let cap = self.limits.mailbox_cap;
                state.enqueue(message.clone(), cap);
                let report = SendReport {
                    message_id: id,
                    receipts: vec![Receipt {
                        to: Arc::clone(&target.id),
                        outcome: Outcome::Failed(reason),
                    }],
                };
                if let Some(nonce) = req.nonce.as_deref() {
                    state.record_nonce(&message.from, nonce, &report);
                }
                return Ok(report);
            }
        };

        let report = SendReport {
            message_id: id,
            receipts: vec![Receipt {
                to: Arc::clone(&target.id),
                outcome,
            }],
        };
        if !matches!(report.receipts[0].outcome, Outcome::Failed(_)) || req.nonce.is_some() {
            let mut state = self.lock();
            if !matches!(report.receipts[0].outcome, Outcome::Failed(_)) {
                state.record_delivery_marks(&message, &target.id);
            }
            if let Some(nonce) = req.nonce.as_deref() {
                state.record_nonce(&message.from, nonce, &report);
            }
        }
        Ok(report)
    }

    async fn send_broadcast(&self, req: SendRequest) -> Result<SendReport, IrcError> {
        let body = req.body.trim();
        if req.progress {
            return Err(IrcError::ProgressBroadcast);
        }
        if self.limits.max_auto_turns > 0 && req.hop > self.limits.max_auto_turns {
            let mut state = self.lock();
            state.stats.loop_blocked += 1;
            return Err(IrcError::LoopLimitReached {
                to: "all".to_string(),
                hop: req.hop,
                max_hops: self.limits.max_auto_turns,
            });
        }
        if let Some(nonce) = req.nonce.as_deref() {
            let mut state = self.lock();
            if let Some(cached) = state.find_nonce(req.from.as_ref(), nonce) {
                state.stats.deduplicated += 1;
                return Ok(cached);
            }
        }

        let targets = self
            .directory
            .broadcast_targets(req.from.as_ref())
            .await
            .map_err(IrcError::Directory)?;
        let sender_meta = self.directory.sender_meta(req.from.as_ref());
        let id = MessageId(self.next_id());
        let ts_ms = now_ms();
        let shared: Arc<str> = Arc::from(body);
        {
            let mut state = self.lock();
            state.stats.body_allocations += 1;
            state.stats.sent += 1;
        }

        let legs: Vec<(Endpoint, IrcMessage)> = targets
            .into_iter()
            .map(|target| {
                let message = IrcMessage {
                    id,
                    seq: self.next_id(),
                    from: Arc::clone(&req.from),
                    to: Arc::clone(&target.id),
                    from_handle: sender_meta.handle.clone(),
                    from_workspace: sender_meta.workspace.clone(),
                    body: Arc::clone(&shared),
                    ts_ms,
                    reply_to: req.reply_to,
                    broadcast: true,
                    progress: false,
                    wake_relay: req.wake_relay,
                    external: target.external,
                    hop: req.hop,
                };
                (target, message)
            })
            .collect();

        let receipts = self.deliver_broadcast(legs).await;
        let report = SendReport {
            message_id: id,
            receipts,
        };
        if let Some(nonce) = req.nonce.as_deref() {
            self.lock().record_nonce(&req.from, nonce, &report);
        }
        Ok(report)
    }

    async fn deliver_broadcast(&self, legs: Vec<(Endpoint, IrcMessage)>) -> Vec<Receipt> {
        let inflight = AtomicU64::new(0);
        let high_water = AtomicU64::new(0);
        let limit = self.limits.broadcast_concurrency.max(1);
        let inflight_ref = &inflight;
        let high_water_ref = &high_water;
        let mut receipts: Vec<Receipt> = stream::iter(legs)
            .map(|(target, message)| async move {
                let current = inflight_ref.fetch_add(1, Ordering::SeqCst) + 1;
                high_water_ref.fetch_max(current, Ordering::SeqCst);
                let receipt = self.deliver_broadcast_leg(&target, &message).await;
                inflight_ref.fetch_sub(1, Ordering::SeqCst);
                receipt
            })
            .buffer_unordered(limit)
            .collect()
            .await;
        let observed = high_water.load(Ordering::SeqCst);
        {
            let mut state = self.lock();
            if observed > state.stats.broadcast_inflight_high_water {
                state.stats.broadcast_inflight_high_water = observed;
            }
        }
        receipts.sort_by(|left, right| left.to.cmp(&right.to));
        receipts
    }

    /// Deliver one broadcast leg to one target and record the outcome.
    async fn deliver_broadcast_leg(&self, target: &Endpoint, message: &IrcMessage) -> Receipt {
        let handed = {
            let mut state = self.lock();
            if state.deliver_to_waiter(message) {
                state.record_delivery_marks(message, &target.id);
                true
            } else {
                false
            }
        };
        if handed {
            return Receipt {
                to: Arc::clone(&target.id),
                outcome: Outcome::Injected,
            };
        }

        let from_parent = target.parent.as_ref().is_some_and(|parent| *parent == message.from);
        let outcome = match self.deliver.deliver(target, message, from_parent).await {
            DeliverResult::Injected => Outcome::Injected,
            DeliverResult::Woken => Outcome::Woken,
            DeliverResult::Unavailable(reason) => {
                self.forget(target.id.as_ref());
                Outcome::Failed(reason)
            }
            DeliverResult::Errored(reason) => {
                let mut state = self.lock();
                if state.deliver_to_waiter(message) {
                    state.record_delivery_marks(message, &target.id);
                    return Receipt {
                        to: Arc::clone(&target.id),
                        outcome: Outcome::Injected,
                    };
                }
                let cap = self.limits.mailbox_cap;
                state.enqueue(message.clone(), cap);
                Outcome::Failed(reason)
            }
        };
        if !matches!(outcome, Outcome::Failed(_)) {
            self.lock().record_delivery_marks(message, &target.id);
        }
        Receipt {
            to: Arc::clone(&target.id),
            outcome,
        }
    }

    /// Consume the oldest buffered message, optionally only from `from`.
    pub fn take(&self, me: &str, from: Option<&str>) -> Option<IrcMessage> {
        self.lock().take_from_mailbox(me, from)
    }

    /// Consume every buffered message, optionally only from `from`, oldest first.
    pub fn drain(&self, me: &str, from: Option<&str>) -> Vec<IrcMessage> {
        self.lock().drain_from_mailbox(me, from)
    }

    pub fn unread_count(&self, me: &str) -> usize {
        self.lock().unread(me)
    }

    pub fn sent_since(&self, from: &str, to: &str, since_seq: u64) -> bool {
        self.lock().sent_since(from, to, since_seq)
    }

    pub fn unanswered_sends(&self, from: &str) -> Vec<Unanswered> {
        self.lock().unanswered_sends(from)
    }

    /// Drop every trace of `agent`: mailbox, seen ids, nonce cache, pair rates,
    /// parked waiters, and reply marks.
    pub fn forget(&self, agent: &str) {
        self.lock().forget(agent);
    }

    pub fn limits(&self) -> &IrcLimits {
        &self.limits
    }

    pub fn stats(&self) -> IrcStats {
        self.lock().stats
    }

    pub fn directory(&self) -> &Arc<dyn Directory> {
        &self.directory
    }

    /// Block until a message `filter` accepts arrives, the deadline passes, or `cancel` fires.
    pub async fn wait(
        &self,
        me: &str,
        filter: WaitFilter,
        timeout: Duration,
        cancel: impl Future<Output = ()>,
    ) -> WaitOutcome {
        let timeout = timeout.min(self.limits.wait_max);
        let mut filter = Some(filter);
        // Fast single-lock path when `filter.from` is specified and already
        // present in `unanswered_sends`, avoiding an extra lock and avoiding
        // awaiting `directory.active_children` on the direct-reply hot path.
        let registered = {
            let mut state = self.lock();
            let active_filter = match filter.as_ref() {
                Some(active_filter) => active_filter,
                None => return WaitOutcome::NothingToWaitFor,
            };
            if let Some(message) = state.take_accepted(me, active_filter) {
                return WaitOutcome::Message(message);
            }
            if let Some(from) = active_filter.from.as_ref() {
                let targets: Vec<AgentId> = state
                    .unanswered_sends(me)
                    .into_iter()
                    .filter(|send| send.to == *from)
                    .map(|send| send.to)
                    .collect();
                if !targets.is_empty() {
                    if state.all_targets_wait_on(&targets, me) {
                        return WaitOutcome::Unanswerable(targets);
                    }
                    let id = self.waiter_counter.fetch_add(1, Ordering::Relaxed) + 1;
                    let (tx, rx) = oneshot::channel();
                    if let Some(owned_filter) = filter.take() {
                        state.register_waiter(
                            me,
                            Waiter {
                                id,
                                filter: owned_filter,
                                waits_on: targets.clone(),
                                tx,
                            },
                        );
                        Some((id, rx, targets))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };

        let (waiter_id, rx, targets) = match registered {
            Some(found) => found,
            None => {
                let active_children = self.directory.active_children(me).await;
                let mut state = self.lock();
                let owned_filter = match filter.take() {
                    Some(owned_filter) => owned_filter,
                    None => return WaitOutcome::NothingToWaitFor,
                };
                if let Some(message) = state.take_accepted(me, &owned_filter) {
                    return WaitOutcome::Message(message);
                }
                let unanswered = state.unanswered_sends(me);
                let mut targets: Vec<AgentId> = match owned_filter.from.as_ref() {
                    Some(from) => unanswered
                        .into_iter()
                        .filter(|send| send.to == *from)
                        .map(|send| send.to)
                        .collect(),
                    None => unanswered.into_iter().map(|send| send.to).collect(),
                };
                for child in active_children {
                    if let Some(from) = owned_filter.from.as_ref()
                        && child != *from
                    {
                        continue;
                    }
                    if !targets.iter().any(|existing| existing == &child) {
                        targets.push(child);
                    }
                }
                if targets.is_empty() {
                    return WaitOutcome::NothingToWaitFor;
                }
                if state.all_targets_wait_on(&targets, me) {
                    return WaitOutcome::Unanswerable(targets);
                }
                let id = self.waiter_counter.fetch_add(1, Ordering::Relaxed) + 1;
                let (tx, rx) = oneshot::channel();
                state.register_waiter(
                    me,
                    Waiter {
                        id,
                        filter: owned_filter,
                        waits_on: targets.clone(),
                        tx,
                    },
                );
                (id, rx, targets)
            }
        };
        // From here on the waiter is registered, so any exit short of `settle`
        // or a received message must unregister it.
        let mut guard = PendingWait {
            bus: self,
            me,
            waiter_id,
            rx: Some(rx),
        };

        if self.deliver.has_pending_input(me).await {
            return self.settle(&mut guard, WaitOutcome::PendingInput).await;
        }
        if !self.any_target_can_respond(&targets).await {
            return self.settle(&mut guard, WaitOutcome::NothingToWaitFor).await;
        }

        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        tokio::pin!(cancel);
        let mut recheck = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK);
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let wake = tokio::select! {
                received = guard.receive() => Wake::Received(received),
                _ = &mut deadline => Wake::Deadline,
                _ = &mut cancel => Wake::Cancel,
                _ = recheck.tick() => Wake::Recheck,
            };
            match wake {
                Wake::Received(received) => {
                    // The sender already removed the waiter; there is nothing
                    // left to clean up and no extra lock to take.
                    guard.disarm();
                    return match received {
                        Ok(message) => WaitOutcome::Message(message),
                        Err(_) => WaitOutcome::NothingToWaitFor,
                    };
                }
                Wake::Deadline => return self.settle(&mut guard, WaitOutcome::Timeout).await,
                Wake::Cancel => return self.settle(&mut guard, WaitOutcome::Cancelled).await,
                Wake::Recheck => {
                    if self.deliver.has_pending_input(me).await {
                        return self.settle(&mut guard, WaitOutcome::PendingInput).await;
                    }
                    if !self.any_target_can_respond(&targets).await {
                        return self.settle(&mut guard, WaitOutcome::NothingToWaitFor).await;
                    }
                }
            }
        }
    }

    async fn any_target_can_respond(&self, targets: &[AgentId]) -> bool {
        for target in targets {
            if self.deliver.can_respond(target.as_ref()).await {
                return true;
            }
        }
        false
    }

    /// Unpark the waiter, preferring a message that already reached it over `outcome`.
    async fn settle(&self, guard: &mut PendingWait<'_>, outcome: WaitOutcome) -> WaitOutcome {
        let removed = {
            let mut state = self.lock();
            state.remove_waiter(guard.me, guard.waiter_id)
        };
        if removed {
            let received = guard.try_receive();
            guard.disarm();
            return match received {
                Some(message) => WaitOutcome::Message(message),
                None => outcome,
            };
        }
        // A delivery leg claimed the waiter and is handing the message over.
        // The guard stays armed so an abort during this await still recovers
        // the message through `Drop`.
        let received = guard.receive().await;
        guard.disarm();
        match received {
            Ok(message) => WaitOutcome::Message(message),
            Err(_) => outcome,
        }
    }
}

fn preview_snippet(body: &str, max_chars: usize) -> String {
    crate::envelope::sanitize_identity(body, max_chars)
}

/// Which event ended one parked iteration.
enum Wake {
    Received(Result<IrcMessage, oneshot::error::RecvError>),
    Deadline,
    Cancel,
    Recheck,
}

/// Keeps a parked waiter registered only while its `wait` future is alive.
///
/// The waiter lives in `State`, not on the future's stack, so a future dropped
/// at an await point would otherwise leave it behind forever. If a message
/// already reached the abandoned receiver, `Drop` hands it to the next matching
/// waiter or buffers it, so the reply is not lost.
struct PendingWait<'a> {
    bus: &'a IrcBus,
    me: &'a str,
    waiter_id: u64,
    rx: Option<oneshot::Receiver<IrcMessage>>,
}

impl PendingWait<'_> {
    async fn receive(&mut self) -> Result<IrcMessage, oneshot::error::RecvError> {
        match self.rx.as_mut() {
            Some(rx) => rx.await,
            None => std::future::pending().await,
        }
    }

    fn try_receive(&mut self) -> Option<IrcMessage> {
        take_received(self.rx.as_mut()?)
    }

    fn disarm(&mut self) {
        self.rx = None;
    }
}

impl Drop for PendingWait<'_> {
    fn drop(&mut self) {
        let Some(mut rx) = self.rx.take() else {
            return;
        };
        // Recovery and removal share the lock with `hand_off`'s take-and-send,
        // so the two serialize: either the hand-off already put the message in
        // `rx` (and it is recovered here), or the waiter is removed before any
        // sender can claim it.
        let mut state = self.bus.lock();
        let recovered = take_received(&mut rx);
        state.remove_waiter(self.me, self.waiter_id);
        if let Some(message) = recovered
            && !state.deliver_to_waiter(&message)
        {
            let cap = self.bus.limits.mailbox_cap;
            state.enqueue_recovered(message, cap);
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Take a message that already reached the receiver, if any.
///
/// `Err` covers both "nothing yet" and "sender gone"; the caller treats both as
/// "nothing to recover". The obvious shorthand is rejected by the repository's
/// swallowed-error gate, so the match stays explicit.
#[expect(
    clippy::manual_ok_err,
    reason = "the swallowed-error gate rejects the shorthand; both error cases mean nothing arrived"
)]
fn take_received(rx: &mut oneshot::Receiver<IrcMessage>) -> Option<IrcMessage> {
    match rx.try_recv() {
        Ok(message) => Some(message),
        Err(_) => None,
    }
}

#[cfg(test)]
#[path = "wait_latency_tests.rs"]
mod wait_latency_tests;

#[cfg(test)]
#[path = "cancel_safety_tests.rs"]
mod cancel_safety_tests;
