//! `/new`, `/switch`, `/resume`, `/clear-context`, `/compact`, `/rename` and
//! `/swarm`: what changing the session refuses, and the new session or child
//! the bridge is asked for.
//!
//! The commands that change the session share one refusal rule and one warning:
//! a running turn's events would arrive for a session the client no longer
//! shows, and the queue that turn is still working through belongs to it, so
//! the change waits. A model or an effort still waiting for its turn-end pass
//! waits for the same reason: the change would drop it. A connection that is
//! gone has no session to change to. The strings are built here rather than
//! copied per command, so a refusal always names the command the user typed.
//!
//! `/swarm` only reads until a row is chosen, and the choice is an attach like
//! the others: it waits under the same rule, so a working turn is never left
//! showing a conversation the client no longer follows.

use horon_agent_sdk::RuntimeCommand;

use super::{Action, App};
use crate::i18n::{self, DetailKey};
use crate::overlays::picker::{Kind, Picker};

impl App {
    /// Start a new session in the directory the client is working in.
    pub(crate) fn start_new_session(&mut self) -> Option<Action> {
        if !self.session_change_allowed("new") {
            return None;
        }
        // The answer's notice depends on this: an attach answer says the stored
        // session was resumed, while a fresh one says it was started, and its
        // empty history is the state the daemon just created rather than a
        // stored conversation with nothing in it.
        self.new_session_pending = true;
        Some(Action::NewSession)
    }

    /// `/session`: this session's details, or `delete` to remove it and start
    /// a new one, as omp's command does.
    ///
    /// The delete starts the new session first and removes the old one only
    /// once the client has left it, because the daemon refuses to delete a
    /// session a client is attached to. omp's `pin` binds a stored OAuth account;
    /// this build keeps none, so it is answered rather than ignored.
    pub(crate) fn run_session(&mut self, arguments: &str) -> Option<Action> {
        let lang = self.language;
        let mut words = arguments.split_whitespace();
        match (words.next(), words.next()) {
            (None | Some("info"), None) => {
                if self.disconnected {
                    self.warn(i18n::detail(lang, DetailKey::SessionInfoDisconnected));
                    return None;
                }
                Some(Action::SessionInfo)
            }
            (Some("delete"), None) => {
                if !self.session_change_allowed("session delete") {
                    return None;
                }
                let Some(old) = self.session_id.clone() else {
                    self.warn(i18n::detail(lang, DetailKey::SessionDeleteNone));
                    return None;
                };
                self.new_session_pending = true;
                Some(Action::DeleteSession(old))
            }
            (Some("pin"), _) => {
                self.warn(i18n::detail(lang, DetailKey::SessionPinUnsupported));
                None
            }
            _ => {
                self.warn(i18n::detail(lang, DetailKey::SessionUsage));
                None
            }
        }
    }

    /// `/resume`: the list, or the session id typed after it.
    ///
    /// `name` is what the refusal names and `title` is what the panel says, so
    /// two commands that do the same thing read as the two different things a
    /// user typed.
    pub(crate) fn change_session(&mut self, name: &str, title: &str, arguments: &str) -> Option<Action> {
        if !self.session_change_allowed(name) {
            return None;
        }
        let id = arguments.trim();
        if !id.is_empty() {
            return Some(Action::Attach(id.to_string()));
        }
        let empty = crate::i18n::screen(self.language, crate::i18n::ScreenKey::PickerEmptySessions);
        self.picker = Some(Picker::loading(Kind::Sessions, title, empty).with_language(self.language));
        Some(Action::Sessions)
    }

    /// Say that the model starts over while the conversation stays on screen.
    pub(crate) fn note_context_cleared(&mut self) {
        self.transcript.push_notice(crate::i18n::detail(
            self.language,
            crate::i18n::DetailKey::BridgeContextCleared,
        ));
        self.scroll.hold_newest();
    }

    /// `/clear-context` and `/compact`: ask the daemon to reset or compact the
    /// model context of the attached session.
    pub(crate) fn change_context(
        &mut self,
        command: crate::commands::ContextCommand,
        arguments: &str,
    ) -> Option<Action> {
        if !arguments.trim().is_empty() {
            self.warn(i18n::detail(self.language, DetailKey::CommandTakesNoArgs).replace("{cmd}", command.name()));
            return None;
        }
        self.session_change_allowed(command.name())
            .then_some(Action::Context(command))
    }

    /// `/swarm`: the children of the attached session, or the harness's report.
    ///
    /// The bare name opens the list the bridge fills with this session's
    /// children and the parent row that returns to it. Anything typed after the
    /// name still reaches the harness's own `swarm` command, which is where the
    /// enabled flag, the swarm id and the role are reported: the built-in owns
    /// the bare name, not the whole command.
    pub(crate) fn run_swarm(&mut self, arguments: &str) -> Option<Action> {
        let arguments = arguments.trim();
        let lang = self.language;
        if self.disconnected {
            let key = if arguments.is_empty() {
                DetailKey::SwarmListDisconnected
            } else {
                DetailKey::SwarmCmdDisconnected
            };
            self.warn(i18n::detail(lang, key));
            return None;
        }
        if !arguments.is_empty() {
            return Some(Action::Runtime {
                command: RuntimeCommand::Swarm,
                arguments: arguments.split_whitespace().map(str::to_string).collect(),
            });
        }
        let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleSwarm);
        let empty = crate::i18n::screen(self.language, crate::i18n::ScreenKey::PickerEmptySwarm);
        self.picker = Some(Picker::loading(Kind::Swarm, title, empty).with_language(self.language));
        Some(Action::Swarm)
    }

    pub(crate) fn rename_session(&mut self, arguments: &str) -> Option<Action> {
        let title = arguments.trim();
        if title.is_empty() || title.chars().any(char::is_control) {
            self.warn(i18n::detail(self.language, DetailKey::RenameInvalidTitle));
            return None;
        }
        self.session_change_allowed("rename")
            .then(|| Action::Rename(title.to_owned()))
    }

    /// Say that the session works in a folder that is gone, before its first
    /// command fails there. Only a client on the harness's machine can look.
    pub(super) fn warn_of_missing_folder(&mut self, directory: &str) {
        let Some(id) = self.session_id.as_deref().filter(|_| self.workspace_is_local) else {
            return;
        };
        if std::path::Path::new(directory).exists() {
            return;
        }
        let text = i18n::screen(self.language, i18n::ScreenKey::NoticeSessionFolderGone)
            .replace("{dir}", directory)
            .replace("{id}", id);
        self.warn(text);
    }

    /// Take the flag that says the next attach answer started a fresh session.
    pub(crate) fn take_pending_new_session(&mut self) -> bool {
        std::mem::take(&mut self.new_session_pending)
    }

    /// Whether the session may change now, saying why not when it may not.
    ///
    /// Shared with the pickers that choose a session: a row chosen while a turn
    /// is running would leave that turn's events arriving for a conversation the
    /// client no longer shows, which is the same reason a typed `/switch` waits.
    pub(super) fn session_change_allowed(&mut self, name: &str) -> bool {
        let lang = self.language;
        if self.pending_turn {
            self.transcript
                .push_notice(i18n::detail(lang, DetailKey::SessionChangeTurnRunning).replace("{name}", name));
            return false;
        }
        // The turn flag is already down when a held change leaves, and one
        // leaves per pass: a session change here would drop the other, or send
        // it to a session it was never asked for.
        if self.model_after_turn.is_some() || self.effort_after_turn.is_some() {
            self.transcript
                .push_notice(i18n::detail(lang, DetailKey::SessionChangeHeldPending).replace("{name}", name));
            return false;
        }
        if self.disconnected {
            // A warning, not a notice: the client is unusable for sending, and a
            // refused session change is a consequence of that rather than an
            // ordinary answer.
            self.warn(i18n::detail(lang, DetailKey::SessionChangeDisconnected));
            return false;
        }
        true
    }
}
