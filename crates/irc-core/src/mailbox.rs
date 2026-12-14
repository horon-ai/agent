//! Bus state: mailboxes, parked waiters, reply-obligation marks, dedup rings,
//! and per-pair rate limits.

use crate::message::{AgentId, IrcMessage, IrcStats, MessageId, SendReport, Unanswered, WaitFilter};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// Maximum remembered sender nonces per agent for idempotent retries.
const NONCE_CACHE_CAP: usize = 64;
/// Maximum remembered message ids per recipient mailbox to block duplicates.
const SEEN_ID_CAP: usize = 128;

/// One parked `wait`, removable by id so a timeout or cancel leaves no trace.
pub(crate) struct Waiter {
    pub id: u64,
    pub filter: WaitFilter,
    pub waits_on: Vec<AgentId>,
    pub tx: oneshot::Sender<IrcMessage>,
}

/// Nested `(from -> to -> seq)` mark table: O(1) lookup by `&str` without
/// allocating `Arc<str>` keys, and O(peers_of_from) `unanswered_sends`.
type MarkTable = HashMap<AgentId, HashMap<AgentId, u64>>;
type RateTable = HashMap<AgentId, HashMap<AgentId, (Instant, usize)>>;

/// Everything the bus guards with one mutex. No field is touched across an await.
pub(crate) struct State {
    pub mailboxes: HashMap<AgentId, VecDeque<IrcMessage>>,
    pub seen_ids: HashMap<AgentId, VecDeque<MessageId>>,
    pub waiters: HashMap<AgentId, VecDeque<Waiter>>,
    pub last_sent: MarkTable,
    pub last_direct: MarkTable,
    pub last_progress: MarkTable,
    pub nonce_cache: HashMap<AgentId, VecDeque<(Arc<str>, SendReport)>>,
    pub pair_rates: RateTable,
    pub stats: IrcStats,
}

use std::sync::Arc;

impl State {
    pub fn new() -> Self {
        Self {
            mailboxes: HashMap::new(),
            seen_ids: HashMap::new(),
            waiters: HashMap::new(),
            last_sent: HashMap::new(),
            last_direct: HashMap::new(),
            last_progress: HashMap::new(),
            nonce_cache: HashMap::new(),
            pair_rates: HashMap::new(),
            stats: IrcStats::default(),
        }
    }

    /// Look up a cached send report for `(from, nonce)`.
    pub fn find_nonce(&self, from: &str, nonce: &str) -> Option<SendReport> {
        self.nonce_cache
            .get(from)?
            .iter()
            .find(|(saved, _)| saved.as_ref() == nonce)
            .map(|(_, report)| report.clone())
    }

    /// Record a completed `(from, nonce)` report in the sender's bounded ring.
    pub fn record_nonce(&mut self, from: &AgentId, nonce: &str, report: &SendReport) {
        let ring = self.nonce_cache.entry(Arc::clone(from)).or_default();
        if ring.iter().any(|(saved, _)| saved.as_ref() == nonce) {
            return;
        }
        ring.push_back((Arc::from(nonce), report.clone()));
        if ring.len() > NONCE_CACHE_CAP {
            ring.pop_front();
        }
    }

    /// Consume one unit from the `(from, to)` pair rate window; returns `false`
    /// if the pair has exceeded `limit` within `window`.
    pub fn allow_pair_send(&mut self, from: &AgentId, to: &AgentId, limit: usize, window: Duration) -> bool {
        if limit == 0 {
            return true;
        }
        let now = Instant::now();
        let inner = self.pair_rates.entry(Arc::clone(from)).or_default();
        match inner.get_mut(to.as_ref()) {
            Some((started, count)) => {
                if now.saturating_duration_since(*started) >= window {
                    *started = now;
                    *count = 1;
                    true
                } else if *count >= limit {
                    false
                } else {
                    *count += 1;
                    true
                }
            }
            None => {
                inner.insert(Arc::clone(to), (now, 1));
                true
            }
        }
    }

    /// Remove the oldest parked waiter for `to` whose filter accepts `message`.
    pub fn take_matching_waiter(&mut self, to: &str, message: &IrcMessage) -> Option<Waiter> {
        let queue = self.waiters.get_mut(to)?;
        let index = queue.iter().position(|waiter| waiter.filter.accepts(message))?;
        let found = queue.remove(index)?;
        if queue.is_empty() {
            self.waiters.remove(to);
        }
        self.stats.waiters_live = self.stats.waiters_live.saturating_sub(1);
        Some(found)
    }

    /// Hand `message` to the oldest matching waiter, skipping waiters whose
    /// receiver is already gone. Returns whether a waiter took the message.
    pub fn deliver_to_waiter(&mut self, message: &IrcMessage) -> bool {
        loop {
            let Some(waiter) = self.take_matching_waiter(message.to.as_ref(), message) else {
                return false;
            };
            if waiter.tx.send(message.clone()).is_ok() {
                return true;
            }
        }
    }

    pub fn register_waiter(&mut self, me: &str, waiter: Waiter) {
        self.waiters.entry(me.into()).or_default().push_back(waiter);
        self.stats.waiters_live += 1;
    }

    /// Take the oldest buffered message that `filter` accepts.
    pub fn take_accepted(&mut self, me: &str, filter: &WaitFilter) -> Option<IrcMessage> {
        let mailbox = self.mailboxes.get_mut(me)?;
        let index = mailbox.iter().position(|message| filter.accepts(message))?;
        let message = mailbox.remove(index)?;
        if mailbox.is_empty() {
            self.mailboxes.remove(me);
        }
        Some(message)
    }

    /// Remove one parked waiter; returns whether this call removed it.
    pub fn remove_waiter(&mut self, me: &str, id: u64) -> bool {
        match self.waiters.get_mut(me) {
            Some(queue) => {
                let before = queue.len();
                queue.retain(|waiter| waiter.id != id);
                let removed = before.saturating_sub(queue.len());
                if queue.is_empty() {
                    self.waiters.remove(me);
                }
                if removed > 0 {
                    self.stats.waiters_live = self.stats.waiters_live.saturating_sub(removed as u64);
                    true
                } else {
                    false
                }
            }
            None => false,
        }
    }

    /// Whether every target already has a waiter that is itself waiting on `me`.
    pub fn all_targets_wait_on(&self, targets: &[AgentId], me: &str) -> bool {
        !targets.is_empty()
            && targets.iter().all(|target| {
                self.waiters.get(target).is_some_and(|queue| {
                    queue
                        .iter()
                        .any(|waiter| waiter.waits_on.iter().any(|waiting| waiting.as_ref() == me))
                })
            })
    }

    pub fn unread(&self, me: &str) -> usize {
        self.mailboxes.get(me).map_or(0, VecDeque::len)
    }

    /// Record `id` in `recipient`'s bounded seen-id ring; returns `false` if already seen.
    fn mark_seen(&mut self, recipient: &AgentId, id: MessageId) -> bool {
        let seen = self.seen_ids.entry(Arc::clone(recipient)).or_default();
        if seen.contains(&id) {
            return false;
        }
        seen.push_back(id);
        if seen.len() > SEEN_ID_CAP {
            seen.pop_front();
        }
        true
    }

    /// Buffer a message whose live hand-off failed, deduplicating by `MessageId`
    /// and dropping the oldest beyond `cap`.
    pub fn enqueue(&mut self, message: IrcMessage, cap: usize) {
        if !self.mark_seen(&message.to, message.id) {
            self.stats.deduplicated += 1;
            return;
        }
        let mailbox = self.mailboxes.entry(message.to.clone()).or_default();
        mailbox.push_back(message);
        if mailbox.len() > cap {
            mailbox.pop_front();
            self.stats.mailbox_dropped += 1;
        }
        let len = mailbox.len() as u64;
        if len > self.stats.mailbox_high_water {
            self.stats.mailbox_high_water = len;
        }
    }

    /// Buffer a recovered message at its sequence position so a sender's
    /// messages keep their order and `inbox` still reads oldest first.
    ///
    /// The cap still drops from the front, so the oldest message wins over the
    /// newest when the mailbox is full.
    pub fn enqueue_recovered(&mut self, message: IrcMessage, cap: usize) {
        if !self.mark_seen(&message.to, message.id) {
            self.stats.deduplicated += 1;
            return;
        }
        let mailbox = self.mailboxes.entry(message.to.clone()).or_default();
        let index = mailbox
            .iter()
            .position(|queued| queued.seq > message.seq)
            .unwrap_or(mailbox.len());
        mailbox.insert(index, message);
        if mailbox.len() > cap {
            mailbox.pop_front();
            self.stats.mailbox_dropped += 1;
        }
        let len = mailbox.len() as u64;
        if len > self.stats.mailbox_high_water {
            self.stats.mailbox_high_water = len;
        }
    }

    pub fn take_from_mailbox(&mut self, me: &str, from: Option<&str>) -> Option<IrcMessage> {
        let mailbox = self.mailboxes.get_mut(me)?;
        let index = mailbox
            .iter()
            .position(|message| from.is_none_or(|sender| message.from.as_ref() == sender))?;
        let message = mailbox.remove(index)?;
        if mailbox.is_empty() {
            self.mailboxes.remove(me);
        }
        Some(message)
    }

    pub fn drain_from_mailbox(&mut self, me: &str, from: Option<&str>) -> Vec<IrcMessage> {
        let Some(mailbox) = self.mailboxes.remove(me) else {
            return Vec::new();
        };
        let mut kept = VecDeque::new();
        let mut taken = Vec::new();
        for message in mailbox {
            if from.is_none_or(|sender| message.from.as_ref() == sender) {
                taken.push(message);
            } else {
                kept.push_back(message);
            }
        }
        if !kept.is_empty() {
            self.mailboxes.insert(me.into(), kept);
        }
        taken
    }

    /// Targets `from` messaged directly that have not answered since.
    pub fn unanswered_sends(&self, from: &str) -> Vec<Unanswered> {
        let Some(sent_by_from) = self.last_direct.get(from) else {
            return Vec::new();
        };
        let mut unanswered = Vec::with_capacity(sent_by_from.len());
        for (to, seq) in sent_by_from {
            let answered = get_mark(&self.last_sent, to.as_ref(), from).is_some_and(|reply| reply > *seq);
            if answered {
                continue;
            }
            let promised = get_mark(&self.last_progress, to.as_ref(), from).is_some_and(|promise| promise > *seq);
            unanswered.push(Unanswered {
                to: Arc::clone(to),
                seq: *seq,
                promised,
            });
        }
        unanswered.sort_by(|left, right| left.to.cmp(&right.to));
        unanswered
    }

    /// Whether `from` sent `to` anything, progress included, after `since_seq`.
    pub fn sent_since(&self, from: &str, to: &str, since_seq: u64) -> bool {
        get_mark(&self.last_sent, from, to).is_some_and(|seq| seq > since_seq)
            || get_mark(&self.last_progress, from, to).is_some_and(|seq| seq > since_seq)
    }

    /// Record delivery marks for one successful leg.
    pub fn record_delivery_marks(&mut self, message: &IrcMessage, to: &AgentId) {
        if message.progress {
            record_mark(&mut self.last_progress, &message.from, to, message.seq);
        } else {
            record_mark(&mut self.last_sent, &message.from, to, message.seq);
        }
        if !message.broadcast && !message.wake_relay {
            record_mark(&mut self.last_direct, &message.from, to, message.seq);
        }
    }

    pub fn forget(&mut self, agent: &str) {
        self.mailboxes.remove(agent);
        self.seen_ids.remove(agent);
        self.nonce_cache.remove(agent);
        if let Some(removed) = self.waiters.remove(agent) {
            self.stats.waiters_live = self.stats.waiters_live.saturating_sub(removed.len() as u64);
        }
        forget_nested(&mut self.last_sent, agent);
        forget_nested(&mut self.last_direct, agent);
        forget_nested(&mut self.last_progress, agent);
        forget_nested(&mut self.pair_rates, agent);
    }
}

fn get_mark(table: &MarkTable, from: &str, to: &str) -> Option<u64> {
    table.get(from)?.get(to).copied()
}

fn forget_nested<V>(table: &mut HashMap<AgentId, HashMap<AgentId, V>>, agent: &str) {
    table.remove(agent);
    table.retain(|_, inner| {
        inner.remove(agent);
        !inner.is_empty()
    });
}

/// Record a send mark, keeping the newer sequence when legs settle out of order.
pub(crate) fn record_mark(table: &mut MarkTable, from: &AgentId, to: &AgentId, seq: u64) {
    let inner = table.entry(Arc::clone(from)).or_default();
    let entry = inner.entry(Arc::clone(to)).or_insert(0);
    if seq > *entry {
        *entry = seq;
    }
}
