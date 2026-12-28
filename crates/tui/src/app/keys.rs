//! Keystroke, paste and mouse handling: the key map in force decides what a key
//! means, a live prompt or overlay gets the key first, and nothing is swallowed.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{Action, App};
use crate::app::PreviewChange;
use crate::keys::{self, Key};
use crate::overlays::picker::Kind;
use crate::overlays::settings::{Outcome, SettingChange};
use crate::prompts::{Prompt, Response};
use crate::scroll;
use crate::transcript::Decision;

impl App {
    /// Translate one keystroke into an action, if it produced one.
    ///
    /// A live prompt takes every key first, except those of a message being
    /// typed (see [`Self::still_typing`]). The key map
    /// decides what each key means; a printable character that no action claims
    /// is inserted, so a text field cannot lose a letter to a binding.
    pub fn on_key(&mut self, key: KeyEvent) -> Option<Action> {
        if self.input_blocked {
            return None;
        }
        let key = keys::hangul::latin_chord(key);
        // A key means the user is at the client: a mark a finished or failed
        // turn left on the terminal tab has been seen, so it goes before this
        // key changes the state the next report carries.
        self.note_user_attention();
        // With text selected, `ctrl+c` or `cmd+c` copies it instead of
        // cancelling, the scroll keys keep it (it follows the text it covers),
        // and any other key moves on from it.
        if let Some(pressed) = Key::from_event(key)
            && self.selection.is_some()
        {
            if pressed.code == keys::Code::Char('c') && (pressed.ctrl || pressed.cmd) && self.copy_mouse_selection() {
                return None;
            }
            let scrolls = self
                .bindings
                .resolve(keys::Scope::App, &pressed)
                .is_some_and(|id| id.starts_with("app.scroll_"));
            if !scrolls {
                self.selection = None;
            }
        }
        // The popup is read against the draft on screen, before this key
        // changes it, and brought up to date again after it: a key that moved
        // the draft leaves a list that belongs to the text it left behind. A
        // replay is not editing that draft — no key reaches it — so the lists
        // stay closed while the recording is on screen.
        if !self.replaying() {
            self.sync_slash();
            self.sync_suggestions();
        }
        let action = self.handle_key(key);
        self.vim.settle(&mut self.input);
        if !self.replaying() {
            self.sync_slash();
            self.sync_suggestions();
        }
        action
    }

    /// What one keystroke does, with the popup already in line with the draft.
    fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        // The repaint key answers before every surface, and it takes no other
        // key from them: it changes nothing on screen, so a picker, the
        // settings screen or a prompt must not swallow it, and none of their
        // own keys may be claimed in exchange. What it throws away is the
        // frame the terminal holds, not the state it shows.
        if Key::from_event(key)
            .is_some_and(|pressed| self.bindings.resolve_editing(&pressed) == Some(keys::ids::APP_REPAINT))
        {
            self.request_repaint();
            return None;
        }
        // A replay owns the keyboard while it plays: its keys move the playback,
        // and a letter must not reach the draft behind the recording. The two
        // keys that leave the client still leave it.
        if self.replaying() && self.replay_key(key) {
            return None;
        }
        // A side question owns every key while it is open: it is a reading
        // surface, and `esc` there returns to the conversation instead of
        // interrupting the parent's turn. It sits above the picker because it
        // is opened from the draft, where no list can be open.
        if self.side.is_some() {
            return self.side_key(key);
        }
        // A report panel owns every key too; closing it reveals the
        // conversation as it was, and its copy keys queue a copy like any other.
        if let Some(info) = self.info.as_mut() {
            match info.on_key(key) {
                crate::overlays::info::Outcome::Closed => self.info = None,
                crate::overlays::info::Outcome::Copy { label, text } => self.request_copy(label, text),
                crate::overlays::info::Outcome::Handled => {}
            }
            return None;
        }
        // The queue list is a list whose rows are edited rather than chosen,
        // so it is answered before the generic picker that would read `enter`
        // as a choice. It still owns every key while it is open.
        if self.picker.as_ref().is_some_and(|picker| picker.kind() == Kind::Queue) {
            return self.queue_panel_key(key);
        }
        // The job list is the same shape: `delete` acts on the selected row,
        // and every other key stays the list's own.
        if self.picker.as_ref().is_some_and(|picker| picker.kind() == Kind::Jobs) {
            return self.job_panel_key(key);
        }
        // A list sits at the top of the precedence order: while it is open no
        // key reaches the settings screen, a prompt, the slash popup, the
        // scroll keys, the history or the draft underneath it.
        if self.picker.is_some() {
            return self.picker_key(key);
        }
        // An open overlay owns every key: a letter meant for a value must not
        // reach the message being drafted underneath it.
        if let Some(mut overlay) = self.overlay.take() {
            let outcome = overlay.on_key(key);
            match outcome {
                Outcome::Handled => self.overlay = Some(overlay),
                Outcome::Closed => {
                    self.pending_change = None;
                    if self.previewing {
                        self.pending_preview = Some(PreviewChange::Restore);
                    }
                }
                Outcome::Preview(change) => {
                    self.pending_change = None;
                    self.pending_preview = Some(PreviewChange::Apply(change));
                    self.overlay = Some(overlay);
                    return None;
                }
                Outcome::PreviewCancel => {
                    self.pending_preview = Some(PreviewChange::Restore);
                    self.overlay = Some(overlay);
                    return None;
                }
                Outcome::Change(change) => {
                    self.pending_preview = None;
                    self.previewing = false;
                    let sync_action = if change.id == "timezone"
                        && let crate::settings::SettingValue::Str(raw) = &change.value
                    {
                        if let Ok(parsed) = horon_agent_tool_types::TimezoneSetting::parse_strict(raw) {
                            horon_agent_tool_types::set_active_timezone_setting(Some(parsed));
                        }
                        (!self.disconnected).then(|| Action::Runtime {
                            command: horon_agent_sdk::RuntimeCommand::Timezone,
                            arguments: vec![raw.clone()],
                        })
                    } else {
                        None
                    };
                    self.pending_change = Some(change);
                    self.overlay = Some(overlay);
                    return sync_action;
                }
                // A daemon-owned value stays authoritative until readback.
                Outcome::DaemonChange(change) => {
                    if self.disconnected {
                        overlay.notice(
                            crate::i18n::session_format::localize_daemon_reason(
                                self.language,
                                "Not connected to the daemon; no setting was saved.",
                            )
                            .into_owned(),
                        );
                        self.overlay = Some(overlay);
                        return None;
                    }
                    self.overlay = Some(overlay);
                    self.pending_change = None;
                    return daemon_change_action(change);
                }
                // The daemon tab asked for its values again. The screen stays
                // open, showing what it already has until the answer lands.
                Outcome::Reload => {
                    self.overlay = Some(overlay);
                    return Some(Action::DaemonSettings);
                }
            }
            return None;
        }
        let typing = self.still_typing(&key) || self.starts_typing(&key);
        if !typing && let Some(prompt) = self.prompt.as_mut() {
            match prompt.on_key_with(&self.bindings, key) {
                Some(Response::Approval {
                    request_id,
                    approved,
                    always,
                }) => {
                    // The prompt comes down before the answer is sent: the
                    // daemon refuses a second answer to the same request, and a
                    // prompt still on screen invites one.
                    let covered = self.take_prompt();
                    // The row says what the answer was; the event says the
                    // same when it arrives, and deciding twice is harmless.
                    let decision = match (approved, always) {
                        (true, true) => Decision::AllowedAlways,
                        (true, false) => Decision::Allowed,
                        (false, _) => Decision::Denied,
                    };
                    self.transcript.decide_request(&request_id, decision);
                    self.scroll.reflow();
                    self.transcript
                        .push_notice(approval_answer_line(&covered, approved, always, self.language));
                    return Some(Action::Approval {
                        request_id,
                        approved,
                        always,
                    });
                }
                Some(Response::Ask { ask_id, answers }) => {
                    let covered = answers.len();
                    let answered = self.take_prompt();
                    // A provider switch reports its own outcome.
                    if !matches!(answered, Some(Prompt::Ask(ask)) if ask.is_failover()) {
                        self.locally_answered_asks = self.locally_answered_asks.saturating_add(1);
                        self.transcript.push_notice(ask_answer_line(covered, self.language));
                    }
                    return Some(Action::Ask { ask_id, answers });
                }
                None => {
                    // The prompt handles its own keys first. Ctrl+C and an
                    // explicit quit binding can still leave the parked prompt.
                    let pressed = Key::from_event(key);
                    let bound = pressed
                        .as_ref()
                        .and_then(|pressed| self.bindings.resolve_editing(pressed));
                    match bound {
                        Some(keys::ids::APP_CANCEL) if self.pending_turn => {
                            self.withdraw_prompts("the turn was cancelled");
                            return self.cancel_turn();
                        }
                        Some(keys::ids::APP_QUIT) if pressed.is_some_and(is_ctrl_d) => return None,
                        Some(keys::ids::APP_CANCEL | keys::ids::APP_QUIT) => return Some(Action::Quit),
                        // The transcript still scrolls while a prompt waits:
                        // reading further back neither answers the prompt nor
                        // reaches the draft, and these keys are not in the
                        // prompt's scope, so the prompt stays answerable. The
                        // copy keys are the same: reading an earlier answer is
                        // what an approval prompt makes the user do.
                        Some(action) => {
                            if !self.copy_action(action) {
                                self.apply_scroll(action);
                            }
                            return None;
                        }
                        _ => return None,
                    }
                }
            }
        }

        // A capture, a recognition or a playback takes `esc` before the popup
        // and the editor: the key that means "not this" ends the voice activity,
        // and the draft it was going to change stays as it was. A live prompt
        // has already taken every key above, and a prompt arriving cancels the
        // capture before it gets here.
        if key.code == KeyCode::Esc && self.voice.phase() != crate::voice::Phase::Idle {
            self.cancel_voice();
            return None;
        }
        if key.code == KeyCode::Esc && self.voice.live.phase() == crate::voice::live::LivePhase::Capturing {
            self.cancel_live_voice();
            return None;
        }

        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let pressed = Key::from_event(key);
        let bound = pressed.and_then(|pressed| self.bindings.resolve_editing(&pressed));
        // The "nothing matches" row is a popup too: `esc` closes it rather
        // than reaching the turn behind it, so a mistyped command never stops
        // the work the reader was only trying to look past.
        if self.slash.empty().is_some() && (key.code == KeyCode::Esc || bound == Some(keys::ids::APP_INTERRUPT)) {
            self.slash.dismiss();
            return None;
        }
        // The popup sits above the editor and below the prompt, so while it is
        // open the keys that pick a row are its own: `up` and `down` move the
        // selection instead of the history, `esc` closes the list rather than
        // interrupting the turn, and `tab` fills the row it has chosen. Every
        // other key falls through to the editor, which is what keeps the draft
        // editable with the list on screen.
        if self.slash.is_open() {
            // `esc` closes the list whatever `app.interrupt` is bound to: the
            // list is the topmost surface, and a key that means "not this" must
            // not leave it open because a file moved the interrupt key.
            if key.code == KeyCode::Esc || bound == Some(keys::ids::APP_INTERRUPT) {
                self.slash.dismiss();
                return None;
            }
            if let Some(action) = bound {
                match action {
                    keys::ids::EDITOR_HISTORY_PREV => {
                        self.slash.move_by(-1);
                        return None;
                    }
                    keys::ids::EDITOR_HISTORY_NEXT => {
                        self.slash.move_by(1);
                        return None;
                    }
                    // `shift+tab` walks the effort ladder everywhere the draft
                    // is not choosing a command. With the popup open `tab` is
                    // the popup's own key, so its shifted form completes the
                    // row on screen rather than changing the effort under the
                    // list the user is reading.
                    keys::ids::EDITOR_COMPLETE | keys::ids::APP_CYCLE_EFFORT => {
                        self.complete();
                        return None;
                    }
                    // `enter` on a row the draft has not spelled out yet takes
                    // that row, as `tab` does; a draft that already names the
                    // chosen command is sent as typed.
                    keys::ids::APP_SUBMIT if self.slash.enter_takes_row() => {
                        self.complete_selected();
                        return None;
                    }
                    _ => {}
                }
            }
        }
        // A ghost suggestion sits above the editor and below the popup: the
        // accept key fills the rest of the draft, and `esc` puts the offer away
        // instead of interrupting the turn. Every other key reaches the editor,
        // and the sync after this key withdraws an offer the changed draft no
        // longer matches.
        if self.suggestion_available() {
            if key.code == KeyCode::Esc || bound == Some(keys::ids::APP_INTERRUPT) {
                self.suggestions.dismiss();
                return None;
            }
            if bound == Some(keys::ids::EDITOR_ACCEPT_SUGGESTION) {
                self.accept_suggestion();
                return None;
            }
        }
        // Vim's keys come after every surface above the draft and before the
        // map, so `esc` leaves insert mode first and stops the turn only when
        // Vim has nothing left to end.
        let revision = self.input.revision();
        let reply = self.vim.on_key(key, &mut self.input);
        if self.input.revision() != revision {
            self.history.reset();
        }
        match reply {
            crate::vim::Reply::Passed => {}
            crate::vim::Reply::Taken => return None,
            crate::vim::Reply::HistoryPrevious => {
                self.history_previous();
                return None;
            }
            crate::vim::Reply::HistoryNext => {
                self.history_next();
                return None;
            }
            crate::vim::Reply::HistorySearch => {
                self.open_history_search();
                return None;
            }
        }
        match bound {
            Some(keys::ids::APP_SUBMIT) => {
                if key.code == KeyCode::Enter
                    && key.modifiers.is_empty()
                    && !self.settings.boolean("editor.submit_on_enter").unwrap_or(true)
                {
                    self.input.newline();
                    return None;
                }
                let typed = self.input.take();
                self.vim.begin_draft();
                // A backslash at the end of the draft asks for another line
                // rather than a send: the escape comes off and the draft breaks
                // there. Nothing is remembered or queued, because the message
                // is not finished and the next Enter is the one that sends it.
                if let Some(kept) = continued_draft(&typed) {
                    self.input.set_text(&kept);
                    self.input.newline();
                    return None;
                }
                // Every skill address moves to the start of the line; the
                // attachment chips stay where they were put.
                let line = self.compose_draft(typed);
                // An empty `enter` during a turn with something queued stops the
                // turn and delivers the queue now, as oh-my-pi's does; with
                // nothing queued it does nothing.
                if line.trim().is_empty() {
                    return self.deliver_queue_now();
                }
                // The draft is remembered before it is resolved, with its chips:
                // a slash line that turns out to be an error is still a line the
                // user typed, and `up` brings each attachment back with it.
                self.history.record(&line);
                // The candidates belonged to the token that was just sent.
                self.path_cycle = None;
                return self.submit(&line);
            }
            Some(keys::ids::EDITOR_COMPLETE) => {
                self.complete();
                return None;
            }
            Some(keys::ids::EDITOR_HISTORY_SEARCH) => {
                self.open_history_search();
                return None;
            }
            // Only an idle screen reaches this arm: a prompt, an overlay and a
            // picker each take every key before the map is read, so the editor
            // is never opened on top of a question waiting for an answer.
            Some(keys::ids::EDITOR_EXTERNAL) => return Some(Action::EditDraft),
            Some(keys::ids::APP_CANCEL) => {
                // Cancel whenever a turn is actually running, which includes
                // the stretch after a mid-turn error: the daemon has not
                // finished the turn yet, so leaving here would drop it.
                if self.pending_turn {
                    return self.cancel_turn();
                }
                return Some(Action::Quit);
            }
            Some(keys::ids::APP_INTERRUPT) => {
                // `esc` interrupts and never leaves: a stray key on an idle
                // client must not end the session. Anything queued comes back
                // to the editor before the turn stops, so nothing typed is lost
                // with it (`app::steering`).
                if self.pending_turn {
                    return self.interrupt_turn();
                }
                self.stop_local_shell();
                return None;
            }
            Some(keys::ids::APP_FOLLOW_UP) => {
                let typed = self.input.take();
                self.vim.begin_draft();
                let line = self.compose_draft(typed);
                if line.trim().is_empty() {
                    return None;
                }
                self.history.record(&line);
                self.path_cycle = None;
                return self.submit_follow_up(&line);
            }
            Some(keys::ids::APP_DEQUEUE) => return self.dequeue(),
            Some(keys::ids::APP_QUIT) => {
                // `ctrl+d` on this key answers the draft before the session:
                // with text in front of it, the cursor eats the character it
                // sits on, and at the end of the draft there is nothing to eat,
                // so the draft is kept. Only an empty draft leaves, and only
                // while no turn is running: a key meant for the draft must not
                // end work in progress. A file that moves `app.quit` to another
                // key keeps the plain leave there, since this branch then
                // answers a key that is not `ctrl+d`.
                if pressed.is_some_and(is_ctrl_d) {
                    if !self.input.is_empty() {
                        self.history.reset();
                        self.input.delete();
                        return None;
                    }
                    if self.pending_turn {
                        return None;
                    }
                }
                return Some(Action::Quit);
            }
            Some(keys::ids::APP_EXPAND_TOOL) => {
                self.expand_tool();
                return None;
            }
            Some(keys::ids::APP_TOGGLE_TOOL_ACTIVITY) => {
                self.toggle_tool_activity();
                return None;
            }
            Some(keys::ids::APP_CYCLE_EFFORT) => return self.cycle_effort(),
            Some(keys::ids::APP_PICK_MODEL) => return self.pick_model(),
            // Copying reads what is already on screen and edits nothing: it
            // returns before the editor, so the draft, its history and the
            // caret stay exactly where they were, and `alt+c` does not type a
            // `c` into the message being written.
            Some(keys::ids::APP_COPY_DRAFT) => {
                self.copy_draft();
                return None;
            }
            Some(keys::ids::APP_COPY_LINE) => {
                self.copy_line();
                return None;
            }
            Some(keys::ids::APP_COPY_LAST) => {
                self.copy_last_answer();
                return None;
            }
            Some(keys::ids::APP_COPY_CODE) => {
                self.copy_newest_code();
                return None;
            }
            Some(keys::ids::APP_CYCLE_MODEL) => return self.cycle_model(true),
            Some(keys::ids::APP_CYCLE_MODEL_BACK) => return self.cycle_model(false),
            Some(keys::ids::APP_RETRY_TURN) => return self.retry_turn(),
            Some(keys::ids::APP_TOGGLE_THINKING) => {
                self.toggle_thinking();
                return None;
            }
            Some(keys::ids::APP_PLAN_MODE) => {
                if self.disconnected {
                    self.warn(crate::i18n::action(
                        self.language,
                        crate::i18n::ActionKey::PlanDisconnected,
                    ));
                    return None;
                }
                return Some(Action::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Plan,
                    arguments: vec!["on".into()],
                });
            }
            Some(keys::ids::APP_VOICE) => {
                self.toggle_voice();
                return None;
            }
            Some(keys::ids::APP_LIVE_VOICE) => {
                self.toggle_live_voice();
                return None;
            }
            // Every edit ends a walk through the history: the draft on screen
            // is being changed, and a later `down` must not replace the change
            // with the entry the walk started from.
            Some(keys::ids::EDITOR_BACKSPACE) => {
                self.history.reset();
                // A skill block sits in the text, and the caret right after one
                // takes the whole address off; an attachment chip is one
                // character of the draft, which the editor takes whole.
                if self.remove_skill_before_caret() {
                    return None;
                }
                self.input.backspace();
            }
            Some(keys::ids::EDITOR_PASTE_IMAGE) => {
                let image = crate::attachments::clipboard_image().and_then(crate::attachments::Image::from_bytes);
                self.attach_image(image);
            }
            Some(keys::ids::EDITOR_DELETE) => {
                self.history.reset();
                self.input.delete();
            }
            Some(keys::ids::EDITOR_KILL_TO_START) => {
                self.history.reset();
                self.input.kill_to_start();
            }
            Some(keys::ids::EDITOR_KILL_TO_END) => {
                self.history.reset();
                self.input.kill_to_end();
            }
            Some(keys::ids::EDITOR_DELETE_WORD) => {
                self.history.reset();
                self.input.delete_word();
            }
            Some(keys::ids::EDITOR_LEFT) => self.input.left(),
            Some(keys::ids::EDITOR_RIGHT) => self.input.right(),
            Some(keys::ids::EDITOR_HOME) => self.input.home(),
            Some(keys::ids::EDITOR_END) => self.input.end(),
            Some(keys::ids::EDITOR_WORD_LEFT) => self.input.word_left(),
            Some(keys::ids::EDITOR_WORD_RIGHT) => self.input.word_right(),
            Some(keys::ids::EDITOR_NEWLINE) => self.input.newline(),
            Some(keys::ids::EDITOR_HISTORY_PREV) => self.history_previous(),
            Some(keys::ids::EDITOR_HISTORY_NEXT) => self.history_next(),
            // Whatever else the map names is the transcript's own scrolling:
            // the view moves and the draft, its history and the caret stay
            // exactly where they were.
            _ => {
                if let Some(action) = bound {
                    self.apply_scroll(action);
                }
            }
        }
        match key.code {
            // A key that would type an anchor's character is ignored: only an
            // attachment the client stored may be one.
            KeyCode::Char(character) if crate::anchor::is_reserved(character) => {}
            // An Alt chord is a shortcut, not text. A macOS terminal sends
            // Option-← and Option-→ as `alt+b` and `alt+f`, and an unbound one
            // would otherwise type its letter into the draft. A character the
            // terminal composed with Option (`∫`, `ƒ`) arrives without the Alt
            // modifier and is still typed.
            KeyCode::Char(character) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.history.reset();
                self.input.insert(character);
            }
            _ => {}
        }
        None
    }

    /// Take one paste into the draft.
    ///
    /// A paste never submits and never answers anything: pasted text arriving
    /// at a prompt would let a copied `y` approve a tool call, so a paste while
    /// a prompt or the settings screen is open is dropped, exactly as its
    /// keystrokes would be. Otherwise the whole text lands in the draft as one
    /// edit, with its line breaks kept.
    pub fn on_paste(&mut self, text: &str) {
        if self.input_blocked
            || self.prompt.is_some()
            || self.overlay.is_some()
            || self.picker.is_some()
            || self.side.is_some()
            || self.info.is_some()
            || self.replaying()
        {
            return;
        }
        self.history.reset();
        self.vim.watch(&self.input);
        self.paste_into_draft(text);
        self.vim.settle(&mut self.input);
    }

    fn paste_into_draft(&mut self, text: &str) {
        // Files dropped onto the terminal arrive as their paths, and a paste of
        // a clipboard that holds only an image arrives empty: each image
        // becomes a chip at the caret rather than text. A path that cannot be
        // read stays as text, so the drop loses nothing.
        if let Some(paths) = crate::attachments::image_paths(text) {
            for path in paths {
                match crate::attachments::read_image_file(&path) {
                    Ok(image) => self.attach_image(Ok(image)),
                    Err(message) => {
                        self.warn(format!("image: {message}"));
                        self.input.insert_text(&format!("{} ", path.display()));
                    }
                }
            }
            return;
        }
        if text.is_empty() {
            if let Ok(bytes) = crate::attachments::clipboard_image() {
                self.attach_image(crate::attachments::Image::from_bytes(bytes));
            }
            return;
        }
        let text = crate::anchor::strip(text);
        // A paste longer than ten lines or a thousand characters becomes one
        // `📄` chip, whose text the send puts back in its place, as in omp. A
        // paste of nothing but blanks stays text, so it never sends a blank
        // message.
        if crate::attachments::collapses(&text) && !text.trim().is_empty() {
            let stripped = crate::look::strip_ansi_escapes(&text);
            let kept: String = stripped
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .chars()
                .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
                .collect();
            self.attach_text(kept);
            return;
        }
        self.input.insert_text(&text);
    }

    /// Move the transcript view for one of the scroll actions.
    ///
    /// Answers whether the action moved it, so a caller holding a key back can
    /// tell a scroll key from one it has no use for. The offset is not bounded
    /// here: the next frame measures the content and clamps it, which is what
    /// makes a page past the first row stop at the first row.
    fn apply_scroll(&mut self, action: &str) -> bool {
        match action {
            keys::ids::APP_SCROLL_PAGE_UP => self.scroll.up(self.page_rows()),
            keys::ids::APP_SCROLL_PAGE_DOWN => self.scroll.down(self.page_rows()),
            keys::ids::APP_SCROLL_UP => self.scroll.up(1),
            keys::ids::APP_SCROLL_DOWN => self.scroll.down(1),
            keys::ids::APP_SCROLL_BOTTOM => self.scroll.to_bottom(),
            // Exact top offset when measured, else clamped on the next draw.
            keys::ids::APP_SCROLL_TOP => self.scroll.to_top(self.page_rows()),
            _ => return false,
        }
        self.select_tool_in_view();
        true
    }

    /// Make the tool call on screen the one the expand key acts on.
    ///
    /// The view is the selection: scrolling to an earlier result makes that
    /// result the one `ctrl+o` opens, and following the end selects the newest
    /// kept call again. The row arithmetic lives here because the scrollback
    /// owns the heights and the offset; the transcript owns which item sits at
    /// a row.
    fn select_tool_in_view(&mut self) {
        if self.scroll.is_following() {
            self.transcript.select_newest_tool();
            return;
        }
        // Without a measurement from a held frame there is no row to map, and
        // the selection is left where it was rather than guessed.
        let Self {
            scroll,
            transcript,
            viewport_height,
            ..
        } = self;
        let (Some(heights), Some(total), Some(view)) = (scroll.heights(), scroll.total_height(), *viewport_height)
        else {
            return;
        };
        let view = usize::from(view.saturating_sub(1).max(1));
        let top = total.saturating_sub(scroll.offset()).saturating_sub(view);
        transcript.select_tool_at(heights, top, view);
    }

    /// Draw or hide the record of finished tool calls for this session.
    ///
    /// The setting is persisted from `/settings`; this key is the quick look
    /// the conversation needs while a turn runs, so it changes what this client
    /// draws now and leaves the file alone.
    fn toggle_tool_activity(&mut self) {
        let show = !self.transcript.show_tool_activity();
        self.transcript.set_tool_activity(show);
        // Rows appeared or went away without output arriving: the held view
        // keeps the row it was reading instead of jumping.
        self.scroll.reflow();
        self.select_tool_in_view();
    }

    /// Show the whole output of the selected cut tool call, or the preview.
    ///
    /// With nothing to expand the key says so, because a key that silently does
    /// nothing reads as a broken key rather than an empty one.
    fn expand_tool(&mut self) {
        // The frame just drawn knows where the view sits; a scroll key pressed
        // before that frame cannot select a result it had no measurement for,
        // so the press settles the selection again here.
        self.select_tool_in_view();
        if self.transcript.toggle_expand() {
            // The height of one block just changed without output arriving:
            // the held view is recounted and moved by the difference, which
            // keeps the row on screen where it was instead of jumping to the
            // end of the conversation.
            self.scroll.reflow();
        } else {
            self.transcript.push_notice(crate::tool_expand::NOTHING_TO_EXPAND);
        }
    }

    /// Rows one scroll page covers: the transcript pane as it was last drawn.
    ///
    /// A held view spends the pane's bottom row on the follow indicator, so a
    /// page is never taller than the rows it can actually move.
    pub(super) fn page_rows(&self) -> usize {
        usize::from(self.viewport_height.unwrap_or(24).saturating_sub(1).max(1))
    }

    /// Take a mouse event into the transcript view or the draft.
    ///
    /// The wheel is used only while `transcript.mouse_scroll` holds the capture
    /// that makes the terminal report it, and the settings screen covers the
    /// pane the wheel would move. A left click in the draft places the caret at
    /// the cell it covered on the last frame; a click elsewhere on screen has
    /// nothing to mean. The `/session` panel takes the wheel and the left
    /// button itself while it is open, so a drag selects its report.
    pub fn on_mouse(&mut self, mouse: MouseEvent) {
        if self.input_blocked {
            return;
        }
        if self.mouse_scroll
            && let Some(info) = self.info.as_mut()
        {
            match mouse.kind {
                MouseEventKind::ScrollUp => info.scroll_up(1),
                MouseEventKind::ScrollDown => info.scroll_down(1),
                MouseEventKind::Down(MouseButton::Left) => info.press(mouse.column, mouse.row),
                MouseEventKind::Drag(MouseButton::Left) => info.drag(mouse.column, mouse.row),
                MouseEventKind::Up(MouseButton::Left) => info.release(),
                _ => {}
            }
            return;
        }
        if !self.mouse_scroll || self.overlay.is_some() || self.picker.is_some() || self.side.is_some() {
            return;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll.up(scroll::WHEEL_ROWS),
            MouseEventKind::ScrollDown => self.scroll.down(scroll::WHEEL_ROWS),
            // The capture that reports the wheel also takes the terminal's own
            // drag selection, so the client selects: a press starts a range in
            // the conversation, a drag extends it (past an edge it scrolls),
            // and the release keeps it on screen for `ctrl+c` to copy.
            MouseEventKind::Down(MouseButton::Left) => {
                self.input.place_caret(mouse.column, mouse.row);
                self.vim.settle(&mut self.input);
                let bottom = self
                    .pane
                    .top
                    .saturating_add(u16::try_from(self.pane.rows).unwrap_or(u16::MAX));
                self.selection = (self.pane.rows > 0 && mouse.row >= self.pane.top && mouse.row < bottom)
                    .then(|| crate::selection::Selection::start(self.pane.locate(mouse.column, mouse.row).0));
                return;
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let (point, edge) = self.pane.locate(mouse.column, mouse.row);
                if let Some(selection) = self.selection.as_mut() {
                    selection.extend(point, edge);
                }
                return;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(selection) = self.selection.as_mut()
                    && !selection.finish()
                {
                    self.selection = None;
                }
                return;
            }
            _ => return,
        }
        self.select_tool_in_view();
    }

    /// Move up: through the lines of the draft, then back through the history.
    fn history_previous(&mut self) {
        if self.input.up() {
            return;
        }
        let current = self.input.text();
        if let Some(entry) = self.history.previous(&current) {
            self.input.set_text(&entry);
        }
    }

    /// Move down: through the lines of the draft, then forward through the
    /// history and back to the draft the walk started from.
    fn history_next(&mut self) {
        if self.input.down() {
            return;
        }
        if let Some(entry) = self.history.forward() {
            self.input.set_text(&entry);
        }
    }
}

/// Whether a keystroke is the shipped `ctrl+d`.
///
/// Only this spelling carries the draft-aware meaning; `app.quit` on any other
/// key leaves exactly as it always did. Shift on a character never reaches
/// [`Key`] (the terminal sends the character itself), and alt makes it another
/// key, which keeps `alt+ctrl+d` out of the draft branch.
fn is_ctrl_d(key: Key) -> bool {
    key.code == keys::Code::Char('d') && key.ctrl && !key.alt
}

/// The draft with the backslash that asks for another line taken off.
///
/// A draft ends in a continuation when its last character is a backslash that is
/// not itself escaped, so an odd run of trailing backslashes breaks the line and
/// an even run is that many literal backslashes and sends the draft as typed. A
/// backslash anywhere else is text, and so is a space after the last backslash:
/// the run has to reach the end of the draft.
fn continued_draft(draft: &str) -> Option<String> {
    let trailing = draft.chars().rev().take_while(|character| *character == '\\').count();
    if trailing.is_multiple_of(2) {
        return None;
    }
    draft.strip_suffix('\\').map(str::to_string)
}

/// The line the transcript keeps after an approval is answered.
///
/// An answer is recorded, not resumed. A tool call outside an ACP permission
/// bridge is refused with "Nothing was executed", and only the model calling the
/// same tool again runs it: the gate reads the recorded decision on the retry
/// and then removes the request (`crates/app-core/src/tool/permission_bridge.rs`,
/// module doc; `Registry::approval_refusal` in `crates/app-core/src/tool/mod.rs`).
/// A line that just said "approved" would read as "it ran".
///
/// `allow_always` is not a rule either: the daemon has no persistent always
/// store, and records the answer as one approval
/// (`crates/app-core/src/server/client_ask.rs`).
fn approval_answer_line(
    covered: &Option<Prompt>,
    approved: bool,
    always: bool,
    language: horon_agent_tool_types::Language,
) -> String {
    let action = match covered {
        Some(Prompt::Approval(approval)) => approval.action.as_str(),
        Some(Prompt::Ask(_)) | None => "the call",
    };
    let key = match (approved, always) {
        (true, true) => crate::i18n::ScreenKey::NoticeApprovalAllowedAlways,
        (true, false) => crate::i18n::ScreenKey::NoticeApprovalAllowed,
        (false, _) => crate::i18n::ScreenKey::NoticeApprovalDenied,
    };
    crate::i18n::screen(language, key).replace("{action}", action)
}

/// The line the transcript keeps after a question set is answered.
///
/// The ask tool waits for the answer on the connection that advertised
/// `supports_ask_requests`, so an answer releases the call rather than being
/// remembered for a retry (`crates/app-core/src/server/client_ask.rs`).
fn ask_answer_line(answers: usize, language: horon_agent_tool_types::Language) -> String {
    let counted = if answers == 1 {
        crate::i18n::screen(language, crate::i18n::ScreenKey::AskAnswerCountOne).to_string()
    } else {
        crate::i18n::screen(language, crate::i18n::ScreenKey::AskAnswerCountMany).replace("{n}", &answers.to_string())
    };
    crate::i18n::screen(language, crate::i18n::ScreenKey::NoticeAskAnswered).replace("{counted}", &counted)
}

/// The daemon command a confirmed daemon-owned row sends.
///
/// The client holds no config path of its own for these values, so the daemon
/// writes them: `/memory backend global <kind>` saves the choice and switches
/// the running session in one step.
fn daemon_change_action(change: SettingChange) -> Option<Action> {
    use crate::settings::SettingValue;
    let arguments = match (change.id, change.value) {
        ("memory.backend", SettingValue::Str(value)) => vec!["backend".into(), "global".into(), value],
        (id, value) if horon_agent_sdk::MEMORY_SETTINGS.iter().any(|setting| setting.key == id) => {
            let value = match value {
                SettingValue::Bool(value) => value.to_string(),
                SettingValue::Number(value) => value.to_string(),
                _ => return None,
            };
            vec!["config".into(), "set".into(), id.into(), value]
        }
        _ => return None,
    };
    Some(Action::Runtime {
        command: horon_agent_sdk::RuntimeCommand::Memory,
        arguments,
    })
}
