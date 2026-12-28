//! Prompts, approvals and questions: what is on screen, what waits behind
//! it, and the words the status line uses for a pending decision.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};

use crate::transcript::Decision;

use super::App;
use crate::prompts::Prompt;

/// How long the draft must rest before a prompt that came up over it takes the
/// keys. A `y` meant for a word must not run a command.
const TYPING_PAUSE: Duration = Duration::from_millis(600);

/// Whether `prompt` is the countdown before a provider switch.
fn is_countdown(prompt: &Prompt) -> bool {
    matches!(prompt, Prompt::Ask(ask) if ask.is_failover())
}

impl App {
    /// Whether `key` goes on with the draft instead of answering the prompt.
    ///
    /// A prompt can come up in the middle of a word. Until the typing pauses,
    /// the keys that write the draft stay with it; any other key ends the
    /// typing and is the prompt's at once.
    pub(crate) fn still_typing(&mut self, key: &KeyEvent) -> bool {
        if !super::opening::edits_draft(key) {
            self.typed_at = None;
            return false;
        }
        let now = Instant::now();
        let typing = self.prompt.is_none() || self.typed_at.is_some_and(|at| now.duration_since(at) < TYPING_PAUSE);
        if typing {
            self.typed_at = Some(now);
        }
        typing
    }

    /// Whether `key` begins a message instead of answering the prompt.
    ///
    /// A printable character that no answer uses starts a draft (such as `m`
    /// in "make", `/` in "/agents", or `@` in "@app.rs"). Without this the
    /// next letters would answer: the `a` of "make" or "/agents" allows a tool
    /// for good. Vim Normal/Visual mode is excluded so command keys do not
    /// mutate the draft behind an open prompt.
    pub(crate) fn starts_typing(&mut self, key: &KeyEvent) -> bool {
        let starts = self.vim.is_inserting()
            && matches!(key.code, KeyCode::Char(ch) if !ch.is_control() && !ch.is_whitespace())
            && super::opening::edits_draft(key)
            && self
                .prompt
                .as_ref()
                .is_some_and(|prompt| !prompt.answers_to(&self.bindings, *key));
        if starts {
            self.typed_at = Some(Instant::now());
        }
        starts
    }

    /// Drop the single oldest non-failover `ask` prompt once one `ask` tool
    /// finishes (for example because another attached client answered it),
    /// leaving any later queued `ask` prompts intact.
    pub(crate) fn dismiss_answered_asks(&mut self) {
        if self.locally_answered_asks > 0 {
            self.locally_answered_asks -= 1;
            return;
        }
        if matches!(&self.prompt, Some(Prompt::Ask(ask)) if !ask.is_failover()) {
            self.take_prompt();
            return;
        }
        if let Some(index) = self
            .waiting_prompts
            .iter()
            .position(|prompt| matches!(prompt, Prompt::Ask(ask) if !ask.is_failover()))
        {
            self.waiting_prompts.remove(index);
        }
    }

    /// Drop the questions a turn was parked on.
    ///
    /// The `ask` tool waits on the connection for as long as its turn runs, so a
    /// question outliving its turn can no longer be answered: the daemon has
    /// already stopped waiting. Approvals are different and are left alone —
    /// their request stays queued with its own deadline.
    pub(crate) fn withdraw_asks(&mut self, reason: &str) {
        self.locally_answered_asks = 0;
        let mut withdrawn = 0;
        if matches!(self.prompt, Some(Prompt::Ask(_))) {
            self.prompt = None;
            withdrawn += 1;
        }
        let before = self.waiting_prompts.len();
        self.waiting_prompts.retain(|prompt| !matches!(prompt, Prompt::Ask(_)));
        withdrawn += before - self.waiting_prompts.len();
        if self.prompt.is_none() {
            self.prompt = self.waiting_prompts.pop_front();
        }
        if withdrawn == 0 {
            return;
        }
        let template = if withdrawn == 1 {
            crate::i18n::screen(self.language, crate::i18n::ScreenKey::NoticeQuestionWithdrawnOne)
        } else {
            crate::i18n::screen(self.language, crate::i18n::ScreenKey::NoticeQuestionWithdrawnMany)
        };
        let reason = crate::i18n::prompt_reason(self.language, reason);
        let notice = template
            .replace("{reason}", &reason)
            .replace("{n}", &withdrawn.to_string());
        self.transcript.push_notice(notice);
    }

    /// The lines the active prompt wants drawn, if any.
    ///
    /// The hints come from the key map in force, so a rebound answer key is the
    /// key the prompt names. A line under the prompt counts the decisions still
    /// waiting behind it: answering the one on screen shows the next, and
    /// without the count a second approval would look like a repeat of the
    /// first.
    pub fn prompt_lines(&self) -> Vec<String> {
        let Some(prompt) = &self.prompt else {
            return Vec::new();
        };
        let mut lines = prompt.lines_with_lang(&self.bindings, self.language);
        // The arguments come from the one line this request is certainly about,
        // so a prompt can only ever show the call it is asking about. No match
        // means the name alone: a guess here already put one call's command on
        // another call's decision.
        if let Prompt::Approval(approval) = prompt
            && let Some(target) = self.transcript.approval_target(approval)
        {
            let action = format!("{}: {target}", approval.action);
            lines[0] =
                crate::i18n::ui(self.language, crate::i18n::UiKey::PromptApprovalNeeded).replace("{action}", &action);
        }
        let waiting = self.waiting_prompts.len();
        if waiting > 0 {
            if self.language == horon_agent_tool_types::Language::En {
                let plural = if waiting == 1 { "" } else { "s" };
                lines.push(format!("  {waiting} more prompt{plural} waiting"));
            } else {
                lines.push(
                    crate::i18n::ui(self.language, crate::i18n::UiKey::PromptMoreWaiting)
                        .replace("{n}", &waiting.to_string()),
                );
            }
        }
        lines
    }

    /// Put a prompt in front of the user, or behind the one already there.
    ///
    /// A prompt takes every key, so the slash popup goes: a list still on screen
    /// under a prompt would claim keys it no longer gets, and its rows would sit
    /// between the decision and the draft it is about.
    pub(crate) fn show_prompt(&mut self, prompt: Prompt) {
        self.slash.dismiss();
        // A question takes the keys, so a capture cannot be finished while one
        // is on screen. It is dropped here instead of running on behind it.
        if self.voice.phase() != crate::voice::Phase::Idle {
            self.voice.abandon();
            self.transcript.push_notice(crate::i18n::session(
                self.language,
                crate::i18n::SessionKey::VoiceCaptureCancelledForPrompt,
            ));
        }
        if self.voice.live.phase() == crate::voice::live::LivePhase::Capturing {
            drop(self.voice.live.end_capture(false));
            self.transcript.push_notice(crate::i18n::session(
                self.language,
                crate::i18n::SessionKey::LiveVoiceCaptureCancelledForPrompt,
            ));
        }
        // A provider switch goes ahead when its few seconds pass, so it is shown
        // at once: behind another decision it would happen unseen.
        if is_countdown(&prompt)
            && let Some(shown) = self.prompt.take()
        {
            self.waiting_prompts.push_front(shown);
        }
        match &self.prompt {
            Some(_) => self.waiting_prompts.push_back(prompt),
            None => self.prompt = Some(prompt),
        }
    }

    /// The daemon resent the prompt to another provider: the countdown that
    /// announced it is over, and the transcript says where the session is now.
    pub(crate) fn failover_switched(&mut self, from: &str, to: &str, reason: &str) {
        self.waiting_prompts.retain(|prompt| !is_countdown(prompt));
        if self.prompt.as_ref().is_some_and(is_countdown) {
            self.prompt = self.waiting_prompts.pop_front();
        }
        self.transcript.push_notice(
            crate::i18n::session(self.language, crate::i18n::SessionKey::FailoverSwitched)
                .replace("{from}", from)
                .replace("{reason}", reason)
                .replace("{to}", to),
        );
    }

    /// Take the prompt on screen down and show the next one, if any.
    ///
    /// Returns the prompt that was on screen, which is what the confirmation
    /// line names.
    pub(crate) fn take_prompt(&mut self) -> Option<Prompt> {
        let taken = self.prompt.take();
        self.prompt = self.waiting_prompts.pop_front();
        taken
    }

    /// Drop the prompts a turn was parked on.
    ///
    /// A prompt belongs to the turn that asked for it. Once that turn is gone
    /// (answered, cancelled, failed, or a lost connection) the decision has no
    /// waiting call behind it, and answering it would be a claim about a run
    /// that no longer exists. The queue goes with it for the same reason.
    pub(crate) fn withdraw_prompts(&mut self, reason: &str) {
        self.locally_answered_asks = 0;
        if self.prompt.is_none() && self.waiting_prompts.is_empty() {
            return;
        }
        let shown = usize::from(self.prompt.is_some()) + self.waiting_prompts.len();
        // A withdrawn approval was never answered, and its row has to say so:
        // left waiting it would claim a decision that is never coming.
        let withdrawn: Vec<String> = self
            .prompt
            .iter()
            .chain(self.waiting_prompts.iter())
            .filter_map(|prompt| match prompt {
                Prompt::Approval(approval) => Some(approval.request_id.clone()),
                Prompt::Ask(_) => None,
            })
            .collect();
        self.prompt = None;
        self.waiting_prompts.clear();
        for request in withdrawn {
            self.transcript.decide_request(&request, Decision::Unanswered);
        }
        // The rows the withdrawn approvals were drawn on changed height.
        self.scroll.reflow();
        let template = if shown == 1 {
            crate::i18n::screen(self.language, crate::i18n::ScreenKey::NoticePromptWithdrawnOne)
        } else {
            crate::i18n::screen(self.language, crate::i18n::ScreenKey::NoticePromptWithdrawnMany)
        };
        let reason = crate::i18n::prompt_reason(self.language, reason);
        let notice = template.replace("{reason}", &reason).replace("{n}", &shown.to_string());
        self.transcript.push_notice(notice);
    }

    /// The pending-decision wording for the `pending` segment.
    pub(crate) fn prompt_label(&self) -> Option<&'static str> {
        match &self.prompt {
            Some(Prompt::Approval(_)) => Some(crate::i18n::screen(
                self.language,
                crate::i18n::ScreenKey::PendingApproval,
            )),
            Some(Prompt::Ask(_)) => Some(crate::i18n::screen(
                self.language,
                crate::i18n::ScreenKey::PendingQuestion,
            )),
            None => None,
        }
    }
}
