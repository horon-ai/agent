//! Messages typed while a turn runs, delivered the way oh-my-pi delivers them.
//!
//! `enter` during a turn steers: the message goes to the daemon at once and
//! the turn reads it at its next delivery point, after the running tool batch
//! or when the model stops. A follow-up (`app.follow_up`, or a draft that
//! starts with `=>` or `->`) waits for the turn to end instead. An empty
//! `enter` stops the turn and delivers the queue now, `esc` stops the turn and
//! hands the queue back to the editor, and `app.dequeue` takes the newest
//! queued message back.
//!
//! A steer is drawn as sent only when the daemon's injection event names its
//! id: acceptance says the daemon holds it, not that the model read it. When
//! a turn ends, every steer it did not read is taken back by id, and so is
//! every steer a stopped or failed turn had read, because such a turn rolls
//! its injected messages back into the daemon's queue. The daemon decides
//! against injection atomically, so a message it reports as taken back was
//! never kept by a turn; it is sent again, or returned to the editor when the
//! user stopped the turn or the turn failed.

use super::queue_input::{format_queue_shorthand, parse_queue_shorthand, split_queued_messages};
use super::{Action, App, Message};
use crate::commands::Invocation;
use crate::sdk_bridge::WithdrawPurpose;

/// Where one steered message stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SteerState {
    /// The request is on its way and the bridge has not answered.
    Sent,
    /// The daemon queued it; no injection has named it yet.
    Accepted,
    /// An injection named it: the running turn read it.
    Delivered,
    /// A withdraw naming it is on its way.
    Withdrawing,
    /// The daemon no longer held it, and no injection has named it.
    Unconfirmed,
}

/// One message this client steered into a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Steer {
    /// This client's id for it, echoed by the injection event.
    pub(crate) id: String,
    pub(crate) message: Message,
    /// The session it was typed for, when the client knew it.
    pub(crate) session_id: Option<String>,
    pub(crate) state: SteerState,
    /// Whether the conversation draws it as sent: an injection named it.
    pub(crate) drawn: bool,
}

impl Steer {
    /// Not read yet: it still waits above the editor.
    fn unresolved(&self) -> bool {
        !self.drawn && self.state != SteerState::Delivered
    }

    /// An answer or an event is still due for it, so a follow-up waits.
    fn awaits_answer(&self) -> bool {
        match self.state {
            SteerState::Withdrawing => true,
            SteerState::Sent | SteerState::Accepted => !self.drawn,
            SteerState::Delivered | SteerState::Unconfirmed => false,
        }
    }

    /// Whether it belongs to the session `current`.
    ///
    /// The ids are compared only when both are known: before the first identity
    /// event the client names no session, and an unknown id never proves a
    /// change.
    fn belongs_to(&self, current: Option<&str>) -> bool {
        match (self.session_id.as_deref(), current) {
            (Some(typed_for), Some(current)) => typed_for == current,
            _ => true,
        }
    }
}

use crate::i18n::{self, SessionKey};

impl App {
    /// Whether a submitted message steers rather than starts a turn.
    ///
    /// A turn is running, or a message this client steered has not been read:
    /// the daemon may be starting a turn with it, and a plain send would race
    /// that turn.
    pub(crate) fn steers_now(&self) -> bool {
        self.pending_turn
            || self
                .steers
                .iter()
                .any(|steer| self.in_force(steer) && steer.unresolved())
    }

    /// Whether a follow-up has to wait for a steer of this session first.
    pub(crate) fn steers_hold_follow_ups(&self) -> bool {
        self.steers
            .iter()
            .any(|steer| self.in_force(steer) && steer.awaits_answer())
    }

    /// The steered messages still waiting for a turn to read them, oldest
    /// first, as the dock lists them.
    pub(crate) fn steering_messages(&self) -> Vec<&Message> {
        self.steers
            .iter()
            .filter(|steer| self.in_force(steer) && steer.unresolved())
            .map(|steer| &steer.message)
            .collect()
    }

    /// Whether a steer belongs to the session in force.
    fn in_force(&self, steer: &Steer) -> bool {
        steer.belongs_to(self.session_id.as_deref())
    }

    pub(crate) fn steer_index(&self, id: &str) -> Option<usize> {
        self.steers.iter().position(|steer| steer.id == id)
    }

    /// Which waiting row with this steer's text is its own: rows hold text,
    /// so two messages saying the same thing are told apart by their order.
    fn steer_row(&self, index: usize) -> usize {
        let display = &self.steers[index].message.display;
        self.steers[..index]
            .iter()
            .filter(|earlier| self.in_force(earlier) && earlier.unresolved() && &earlier.message.display == display)
            .count()
    }

    /// Steer a submitted message into the session, its row waiting above the
    /// editor until a turn reads it.
    pub(crate) fn steer(&mut self, message: Message) -> Action {
        self.transcript.push_queued(message.display.clone());
        self.steer_message(message)
    }

    /// Record a steer under a fresh id and build its request.
    fn steer_message(&mut self, message: Message) -> Action {
        self.steer_serial += 1;
        let id = format!("{}-{}", self.steer_prefix, self.steer_serial);
        let text = message.text.clone();
        self.steers.push(Steer {
            id: id.clone(),
            message,
            session_id: self.session_id.clone(),
            state: SteerState::Sent,
            drawn: false,
        });
        Action::Steer {
            id,
            text,
            session_id: self.session_id.clone(),
        }
    }

    /// The daemon queued a steer.
    ///
    /// A daemon that cannot carry ids never says more, so its acceptance is
    /// drawn as delivery, the timing the client had before ids existed.
    pub(crate) fn steer_accepted(&mut self, id: &str, tracked: bool) {
        let Some(index) = self.steer_index(id) else {
            return;
        };
        if !self.in_force(&self.steers[index]) {
            // Its session is no longer shown: no event of it will arrive here,
            // so nothing is left to wait for.
            self.steers.remove(index);
            return;
        }
        if !tracked {
            let steer = self.steers.remove(index);
            if !steer.drawn {
                self.draw_sent(&steer.message.display);
            }
            return;
        }
        let steer = &mut self.steers[index];
        if steer.state == SteerState::Sent {
            steer.state = SteerState::Accepted;
        }
    }

    /// The harness refused a steer, or the worker would not send it.
    ///
    /// The message goes in front of the follow-ups and leaves first at the
    /// next turn boundary, as a plain send; a send the harness refuses too
    /// holds the queue as any refused send does, so nothing loops. One made
    /// for a session the client left goes to the editor instead, because the
    /// queue here belongs to another conversation.
    ///
    /// A request the lost connection cut (`lost`) may have reached the daemon
    /// all the same, so it is not queued for a second send: it stays tracked
    /// as unconfirmed, and the sweep after the reconnect takes it back by id
    /// and sends it once, or hands it to the editor when the daemon never
    /// held it.
    pub(crate) fn steer_refused(&mut self, id: &str, message: &str, lost: bool) {
        let Some(index) = self.steer_index(id) else {
            return;
        };
        if lost && self.in_force(&self.steers[index]) {
            let steer = &mut self.steers[index];
            if steer.state != SteerState::Withdrawing {
                steer.state = SteerState::Unconfirmed;
            }
            self.warn(message);
            return;
        }
        let steer = self.steers.remove(index);
        if !self.in_force(&steer) {
            self.put_in_editor(vec![steer.message.display]);
            self.warn(i18n::session(self.language, SessionKey::SteerBackInEditor).replace("{message}", message));
            return;
        }
        // The row stays: it is a queued row again, now a follow-up.
        self.queue.insert(0, steer.message);
        self.refresh_queue_panel(0);
        self.warn(message);
    }

    /// The daemon delivered queued interrupts; the ones that carry this
    /// client's ids are drawn as the messages the model read, where it read
    /// them.
    ///
    /// An injection at `turn_start` is a steer that found the session idle and
    /// became the prompt of a new turn, which is running from here on.
    pub(crate) fn steers_injected(&mut self, client_ids: &[String], point: &str) {
        let mut drawn_here = false;
        for id in client_ids {
            let Some(index) = self.steer_index(id) else {
                continue;
            };
            if self.steers[index].drawn {
                continue;
            }
            let in_force = self.in_force(&self.steers[index]);
            let steer = &mut self.steers[index];
            steer.drawn = true;
            if steer.state != SteerState::Withdrawing {
                steer.state = SteerState::Delivered;
            }
            if in_force {
                let display = steer.message.display.clone();
                self.draw_sent(&display);
                drawn_here = true;
            }
        }
        if drawn_here && point == "turn_start" && !self.pending_turn {
            self.note_user_attention();
            self.pending_turn = true;
            self.transcript.begin_turn();
            self.session_status = Some("generating".to_string());
        }
    }

    /// Show a message another window sent, without what the harness added to it,
    /// as the stored conversation shows it.
    pub(crate) fn show_sent_elsewhere(&mut self, text: &str) {
        if let Some(text) = crate::sdk_bridge::strip_user_system_reminders(text) {
            self.transcript.push_user(text);
        }
    }

    /// Settle, at the end of a turn, every steer of this session.
    ///
    /// A turn that ended by itself kept what it read, so those steers are
    /// done. Every other one is taken back by id: each message still on its
    /// way or queued, which the turn ended before reading, and, after a turn
    /// that was stopped or failed, each one it read, which the daemon rolled
    /// back into its queue. The purpose is the one the turn's end asked for
    /// (`esc`, an empty `enter`, a stop) and otherwise to send them again.
    /// Returns how many messages the withdraw names, each one the daemon may
    /// still hold.
    pub(crate) fn sweep_steers(&mut self) -> usize {
        let asked = self.turn_end.take();
        let rolled_back = asked.is_some();
        let purpose = asked.unwrap_or(WithdrawPurpose::Resend);
        let session = self.session_id.clone();
        if !rolled_back {
            self.steers.retain(|steer| {
                !(steer.belongs_to(session.as_deref()) && steer.drawn && steer.state == SteerState::Delivered)
            });
        }
        let mut ids = Vec::new();
        for steer in &mut self.steers {
            if !steer.belongs_to(session.as_deref()) || steer.state == SteerState::Withdrawing {
                continue;
            }
            steer.state = SteerState::Withdrawing;
            ids.push(steer.id.clone());
        }
        let named = ids.len();
        if !ids.is_empty() {
            self.outbox.push_back(Action::Withdraw {
                ids,
                purpose,
                session_id: session,
            });
        }
        named
    }

    /// The daemon's verdict on a withdraw.
    ///
    /// A cancelled id was never kept by a turn: its row comes off the
    /// conversation and the message is sent again or returned to the editor,
    /// as the purpose says. An id the daemon no longer held is settled when an
    /// injection drew it; otherwise it waits for one while a turn runs, and
    /// with no turn running it comes back to the editor rather than being lost.
    pub(crate) fn withdrawn(&mut self, cancelled: &[String], not_queued: &[String], purpose: WithdrawPurpose) {
        let mut to_editor: Vec<String> = Vec::new();
        let mut unconfirmed = false;
        let mut left_behind = false;
        let mut already_read = 0;
        let ids: Vec<String> = self.steers.iter().map(|steer| steer.id.clone()).collect();
        for id in ids {
            let is_cancelled = cancelled.contains(&id);
            if !is_cancelled && !not_queued.contains(&id) {
                continue;
            }
            let Some(index) = self.steer_index(&id) else {
                continue;
            };
            let in_force = self.in_force(&self.steers[index]);
            let row = self.steer_row(index);
            if is_cancelled {
                let steer = self.steers.remove(index);
                let display = steer.message.display.clone();
                if !in_force {
                    left_behind = true;
                    to_editor.push(display);
                    continue;
                }
                if steer.drawn {
                    self.transcript.retract_user(&display);
                }
                match purpose {
                    WithdrawPurpose::Resend => {
                        if steer.drawn {
                            self.transcript.push_queued(display);
                        }
                        let action = self.steer_message(steer.message);
                        self.outbox.push_back(action);
                    }
                    WithdrawPurpose::Editor => {
                        if !steer.drawn {
                            self.transcript.retract_queued(&display, row);
                        }
                        to_editor.push(display);
                    }
                }
                continue;
            }
            if !in_force {
                // Its own session settled it; nothing of it belongs here.
                self.steers.remove(index);
                continue;
            }
            if self.steers[index].drawn {
                self.steers.remove(index);
                if purpose == WithdrawPurpose::Editor {
                    already_read += 1;
                }
                continue;
            }
            if self.pending_turn {
                self.steers[index].state = SteerState::Unconfirmed;
                continue;
            }
            let steer = self.steers.remove(index);
            self.transcript.retract_queued(&steer.message.display, row);
            unconfirmed = true;
            to_editor.push(steer.message.display);
        }
        if !to_editor.is_empty() {
            self.put_in_editor(to_editor);
        }
        if already_read > 0 {
            self.transcript.push_notice(
                i18n::session(self.language, SessionKey::SteerAlreadyRead)
                    .replace("{count}", &already_read.to_string()),
            );
        }
        if unconfirmed {
            self.warn(i18n::session(self.language, SessionKey::SteerUnconfirmed));
        }
        if left_behind {
            self.warn(i18n::session(self.language, SessionKey::SteerLeftBehind));
        }
    }

    /// A withdraw that could not be made.
    ///
    /// Its messages may still be queued, so they wait as unconfirmed while a
    /// turn runs; with none running they come back to the editor with a
    /// warning, because no event will settle them. An answer about messages
    /// the client already settled says nothing worth a line.
    pub(crate) fn withdraw_failed(&mut self, ids: &[String], message: &str) {
        let mut known = false;
        for id in ids {
            let Some(index) = self.steer_index(id) else {
                continue;
            };
            // A steer of the session left behind stays queued there and is
            // read by its next turn; nothing of it is shown here.
            if !self.in_force(&self.steers[index]) {
                self.steers.remove(index);
                continue;
            }
            known = true;
            let steer = &mut self.steers[index];
            if steer.state == SteerState::Withdrawing {
                steer.state = if steer.drawn {
                    SteerState::Delivered
                } else {
                    SteerState::Unconfirmed
                };
            }
        }
        if !known {
            return;
        }
        self.warn(message);
        // With the connection gone the daemon may still hold them: the sweep
        // after the reconnect takes them back, so the editor gets no copy the
        // daemon could also deliver.
        if !self.pending_turn && !self.disconnected {
            self.give_back_unconfirmed();
        }
    }

    /// Put every unconfirmed steer of this session back in the editor.
    fn give_back_unconfirmed(&mut self) {
        let mut texts = Vec::new();
        let mut index = 0;
        while index < self.steers.len() {
            let steer = &self.steers[index];
            if self.in_force(steer) && steer.state == SteerState::Unconfirmed && !steer.drawn {
                let row = self.steer_row(index);
                let steer = self.steers.remove(index);
                self.transcript.retract_queued(&steer.message.display, row);
                texts.push(steer.message.display);
            } else {
                index += 1;
            }
        }
        if !texts.is_empty() {
            self.put_in_editor(texts);
            self.warn(i18n::session(self.language, SessionKey::SteerUnconfirmed));
        }
    }

    /// An error the harness streamed with no request to answer.
    ///
    /// A daemon that acknowledged a steer and then failed to queue it reports
    /// the failure this way; with no turn running, no turn end would ever take
    /// such a message back, so the accepted steers are taken back now.
    pub(crate) fn unsolicited_error(&mut self) {
        if self.pending_turn {
            return;
        }
        let session = self.session_id.clone();
        let mut ids = Vec::new();
        for steer in &mut self.steers {
            if steer.belongs_to(session.as_deref()) && !steer.drawn && steer.state == SteerState::Accepted {
                steer.state = SteerState::Withdrawing;
                ids.push(steer.id.clone());
            }
        }
        if !ids.is_empty() {
            self.outbox.push_back(Action::Withdraw {
                ids,
                purpose: WithdrawPurpose::Editor,
                session_id: session,
            });
        }
    }

    /// Queue messages for the end of the turn.
    ///
    /// With no turn running and nothing ahead of them, the first is sent now and
    /// the rest wait, as oh-my-pi does; otherwise every one waits.
    pub(crate) fn follow_up(&mut self, messages: Vec<Message>) -> Option<Action> {
        if messages.is_empty() {
            return None;
        }
        if self.disconnected {
            for message in messages {
                self.transcript.push_queued(message.display.clone());
                self.queue.push(message);
            }
            self.warn(crate::i18n::action(
                self.language,
                crate::i18n::ActionKey::QueueDisconnected,
            ));
            return None;
        }
        self.resend_held = false;
        self.scroll.to_bottom();
        let mut messages = messages.into_iter();
        let mut action = None;
        if !self.steers_now() && !self.steers_hold_follow_ups() && self.queue.is_empty() {
            let first = messages.next()?;
            action = self.send_or_queue(first.text, Some(first.display));
        }
        let mut queued = 0;
        for message in messages {
            self.transcript.push_queued(message.display.clone());
            self.record_new_assistants();
            self.record_event(crate::recording::Event::User(message.display.clone()));
            self.queue.push(message);
            queued += 1;
        }
        if queued > 0 {
            self.sync_queue_panel();
        }
        action
    }

    /// `app.follow_up`: the draft waits for the turn to end.
    ///
    /// A message or a command file's expansion is queued as one follow-up,
    /// a `=>` draft as its list; any other command runs now, as it would on
    /// `enter`, because it is not a message for the model.
    pub(crate) fn submit_follow_up(&mut self, line: &str) -> Option<Action> {
        // A long paste is written out as `submit` writes it.
        let expanded = self.attachments.expand_texts(line);
        let text = expanded.as_deref().unwrap_or(line);
        if let Some(action) = self.queue_shorthand(text) {
            return action;
        }
        match self.commands.resolve(text) {
            Invocation::Message(message) => self.follow_up(vec![Message::new(message, None)]),
            Invocation::Expanded { display, text } => self.follow_up(vec![Message::new(text, Some(display))]),
            _ => self.submit(line),
        }
    }

    /// A submitted draft that starts with `=>` or `->`: its messages wait for
    /// the turn to end. `None` when the draft is not one.
    pub(crate) fn queue_shorthand(&mut self, text: &str) -> Option<Option<Action>> {
        let body = parse_queue_shorthand(text)?;
        let messages = split_queued_messages(body)
            .into_iter()
            .map(|item| Message::new(item, None))
            .collect();
        Some(self.follow_up(messages))
    }

    /// An empty `enter` during a turn with something queued: stop the turn
    /// and deliver the queue now.
    ///
    /// The steers the turn has not kept are taken back when it ends and sent
    /// first; the follow-ups leave after them, at the end of the turn those
    /// start, as oh-my-pi's abort-and-deliver does.
    pub(crate) fn deliver_queue_now(&mut self) -> Option<Action> {
        if !self.pending_turn {
            return None;
        }
        if self.steering_messages().is_empty() && self.queue.is_empty() {
            return None;
        }
        self.turn_end = Some(WithdrawPurpose::Resend);
        self.transcript.push_notice(crate::i18n::action(
            self.language,
            crate::i18n::ActionKey::QueueStoppingToDeliver,
        ));
        Some(Action::Cancel)
    }

    /// `esc` during a turn: every queued message goes back to the editor and
    /// the turn stops.
    ///
    /// The follow-ups come back now; the steers come back when the stopped
    /// turn has ended, ahead of them, because only then has the daemon rolled
    /// back the ones the turn had read.
    pub(crate) fn interrupt_turn(&mut self) -> Option<Action> {
        self.turn_end = Some(WithdrawPurpose::Editor);
        if !self.queue.is_empty() {
            // From the back, so each row is found by its own place among the
            // rows that share its text.
            for index in (0..self.queue.len()).rev() {
                let row = self.queued_occurrence(index);
                let display = self.queue[index].display.clone();
                self.transcript.retract_queued(&display, row);
            }
            let follow_ups = std::mem::take(&mut self.queue);
            self.refresh_queue_panel(0);
            self.put_in_editor(follow_ups.into_iter().map(|message| message.display).collect());
        }
        self.cancel_turn()
    }

    /// `app.dequeue`: take the newest queued message back into the editor.
    ///
    /// A steer no turn has read goes first, taken back from the daemon by id;
    /// then the newest follow-up, written back as `=>` shorthand when the
    /// editor holds nothing or already holds a `=>` draft, so `enter` queues it
    /// again rather than steering it.
    pub(crate) fn dequeue(&mut self) -> Option<Action> {
        let newest = self.steers.iter().rposition(|steer| {
            self.in_force(steer)
                && !steer.drawn
                && matches!(
                    steer.state,
                    SteerState::Sent | SteerState::Accepted | SteerState::Unconfirmed
                )
        });
        if let Some(index) = newest {
            self.steers[index].state = SteerState::Withdrawing;
            return Some(Action::Withdraw {
                ids: vec![self.steers[index].id.clone()],
                purpose: WithdrawPurpose::Editor,
                session_id: self.session_id.clone(),
            });
        }
        let Some(last) = self.queue.len().checked_sub(1) else {
            self.transcript
                .push_notice(crate::i18n::action(self.language, crate::i18n::ActionKey::QueueEmpty));
            return None;
        };
        let row = self.queued_occurrence(last);
        let message = self.queue.remove(last);
        self.transcript.retract_queued(&message.display, row);
        self.refresh_queue_panel(last.saturating_sub(1));
        let draft = self.input.text();
        let text = if draft.trim().is_empty() {
            format_queue_shorthand(&[message.display])
        } else if let Some(body) = parse_queue_shorthand(draft.trim()) {
            let mut messages = vec![message.display];
            messages.extend(split_queued_messages(body));
            format_queue_shorthand(&messages)
        } else {
            format!("{}\n\n{}", message.display, draft)
        };
        self.input.set_text(&text);
        None
    }

    /// Put messages back in the editor, ahead of whatever is drafted there,
    /// one blank line between each, as oh-my-pi restores a queue.
    pub(crate) fn put_in_editor(&mut self, texts: Vec<String>) {
        let mut parts: Vec<String> = texts.into_iter().filter(|text| !text.trim().is_empty()).collect();
        if parts.is_empty() {
            return;
        }
        let draft = self.input.text();
        if !draft.trim().is_empty() {
            parts.push(draft);
        }
        self.input.set_text(&parts.join("\n\n"));
    }

    /// Draw a steered message as the one the model read, where it read it.
    ///
    /// Its waiting row becomes the message; a row a redraw already dropped (a
    /// reconnect replays the stored conversation) is drawn fresh, so the
    /// message still appears.
    fn draw_sent(&mut self, display: &str) {
        let waiting = self
            .transcript
            .items()
            .iter()
            .any(|item| matches!(item, crate::transcript::Item::Queued(queued) if queued == display));
        if !waiting {
            self.transcript.push_queued(display.to_string());
        }
        self.transcript.promote_queued(display);
    }

    /// The session in force changed: the steers made for the one left behind
    /// stay with it. Returns how many of them no turn there had read.
    ///
    /// Only the ones still waiting for the bridge's answer are kept, so the
    /// answer can say what became of them; nothing else of that session will
    /// arrive here.
    pub(super) fn leave_steers(&mut self, left: Option<&str>) -> usize {
        let Some(left) = left else {
            return 0;
        };
        let mut waiting = 0;
        self.steers.retain(|steer| {
            let belongs = steer.session_id.as_deref().is_none_or(|session| session == left);
            if !belongs {
                return true;
            }
            if steer.unresolved() {
                waiting += 1;
            }
            matches!(steer.state, SteerState::Sent | SteerState::Withdrawing)
        });
        // An unknown session never proves a change, so a steer typed before
        // the first identity event is pinned to the session it was typed in.
        for steer in &mut self.steers {
            steer.session_id.get_or_insert_with(|| left.to_string());
        }
        waiting
    }

    /// Before the client attaches again after a lost connection: a session the
    /// restarted harness replaced holds none of this client's steers, so the
    /// messages no turn read come back to the editor.
    pub(super) fn steers_before_reconnect(&mut self, replaced: bool) {
        if !replaced {
            return;
        }
        let left = self.session_id.clone();
        let mut texts = Vec::new();
        self.steers.retain(|steer| {
            let belongs = steer.belongs_to(left.as_deref());
            if belongs && !steer.drawn {
                texts.push(steer.message.display.clone());
            }
            !belongs
        });
        if !texts.is_empty() {
            self.put_in_editor(texts);
            self.warn(i18n::session(self.language, SessionKey::SteerLeftBehind));
        }
    }

    /// After the client attached again to the same session: the redrawn
    /// conversation lost the waiting rows, so they are drawn again, and
    /// whatever the restarted harness still holds of this client's steers is
    /// taken back, so none is read twice or waits for nothing. They are sent
    /// again unless the user had asked for them back (`esc`) before the drop.
    pub(super) fn steers_after_reconnect(&mut self, asked: Option<WithdrawPurpose>) {
        let waiting: Vec<String> = self
            .steers
            .iter()
            .filter(|steer| self.in_force(steer) && !steer.drawn)
            .map(|steer| steer.message.display.clone())
            .collect();
        for display in waiting {
            self.transcript.push_queued(display);
        }
        self.turn_end = Some(asked.unwrap_or(WithdrawPurpose::Resend));
        self.sweep_steers();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horon_agent_sdk::api::ApiEvent;

    /// A message another window sent, which started a turn or joined a running one,
    /// stands before its answer here too.
    #[test]
    fn a_message_of_another_window_is_shown() {
        let (_sender, receiver) = std::sync::mpsc::channel();
        let mut app = App::new("socket · session".to_string(), receiver);
        let joined = |id: &str, text: Option<&str>| ApiEvent::SoftInterruptInjected {
            session_id: "s1".into(),
            client_ids: vec![id.into()],
            point: "B".into(),
            tools_skipped: None,
            notice: None,
            display_role: None,
            text: text.map(str::to_string),
        };
        app.apply_event(&ApiEvent::PeerUserMessage {
            session_id: "s1".into(),
            text: "starts\n\n<system-reminder>\nadded\n</system-reminder>".into(),
        });
        app.apply_event(&joined("elsewhere", Some("joins")));
        app.apply_event(&joined("older-daemon", None));
        let user = |text: &str| crate::transcript::Item::User(text.to_string());
        assert_eq!(app.transcript.items(), [user("starts"), user("joins")]);
    }
}
