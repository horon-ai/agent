//! Built-in slash commands the client answers itself, and the command
//! registry's reload path when a command directory changes.

use super::{Action, App};
use crate::commands::Local;
use crate::links;
use crate::overlays::picker::{Kind, Picker, Row};
use crate::voice::live::{LiveOutcome, LivePhase, LiveStart};
use crate::voice::{Outcome, Phase, Start};

/// Assistant answers `/links` reads back from the transcript.
const LINK_ANSWERS: usize = 8;

impl App {
    /// Answer a built-in command that the client owns.
    pub(crate) fn run_local(&mut self, command: Local, arguments: &str) -> Option<Action> {
        match command {
            // `/exit` is `/quit` under the name a shell user already has in
            // their fingers; both leave through the same action, so the exit
            // code is the same.
            Local::Quit | Local::Exit => Some(Action::Quit),
            // Listing is a notice and opening is an action the frame loop
            // answers, so neither reaches the bridge thread.
            Local::Artifact => self.run_artifact(arguments),
            Local::Help => match arguments.trim() {
                "" => {
                    // The listing names the keys in force, not the shipped ones: a
                    // rebound key has to be the key the listing shows.
                    let listing = self.commands.help_with(&self.bindings);
                    self.transcript.push_notice(listing);
                    None
                }
                name => {
                    // One leading slash is accepted, so `/help /model` reads the
                    // same as `/help model`; a second one is part of the name.
                    let name = name.strip_prefix('/').unwrap_or(name);
                    let entries = self.commands.entries();
                    match crate::help::detail_in(self.language, &entries, name) {
                        Some(detail) => self.transcript.push_notice(detail),
                        None => self.warn(crate::help::unknown_in(self.language, name, &entries)),
                    }
                    None
                }
            },
            Local::Keys => {
                let text = arguments.trim();
                if !text.is_empty() {
                    match crate::help::find_keys_in(self.language, &self.bindings, text) {
                        Some(found) => {
                            self.transcript.push_notice(found);
                            self.scroll.hold_newest();
                        }
                        None => self.warn(crate::i18n::help_catalog::keys_none(self.language, text)),
                    }
                    return None;
                }
                let path = crate::keys::load::file().display().to_string();
                let listing = format!(
                    "{}\n\n{}",
                    crate::help::key_text_in(self.language, &self.bindings),
                    crate::i18n::help_catalog::keys_find(self.language, &path)
                );
                self.transcript.push_notice(listing);
                // A listing of every key is taller than most panes and would be
                // drawn from its end; the next frame measures it and puts its
                // first row at the top, which the app cannot count for itself
                // because wrapping depends on the pane width.
                self.scroll.hold_newest();
                None
            }
            Local::Clear => {
                // Cleared, not replaced: the transcript owns the display
                // settings (`transcript.show_reasoning`,
                // `transcript.tool_output_lines`), and a fresh one would put
                // the defaults back while /settings kept showing the saved
                // values. Picking a session already clears it this way.
                // The session itself still holds what the pane drops, which
                // the exit line that reopens it has to know.
                if crate::resume_hint::holds_conversation(self.transcript.items()) {
                    self.cleared_conversation.clone_from(&self.session_id);
                }
                self.transcript.clear_pane();
                self.scroll = Default::default();
                None
            }
            Local::Context(command) => self.change_context(command, arguments),
            // Copying is answered here and written by the loop: the app decides
            // what a copy carries and never touches the terminal.
            Local::Copy => self.copy_command(arguments),
            // No argument asks for the list the picker draws; a name still
            // switches straight away, or waits for the turn to end, which is
            // what a script or a habit uses. `/switch` is the same command
            // under the name other agents use for changing the model.
            Local::Model | Local::Switch => match arguments.trim() {
                "" => self.open_models(),
                name => self.ask_model(name),
            },
            // `/effort` answers itself: the ladder is the client's, so an
            // unknown level is refused before a request is made, and the only
            // thing that leaves the client is a level it holds.
            Local::Effort => self.run_effort(arguments),
            // `/new` asks the bridge for a session in the directory the client
            // is in; nothing is claimed on screen until the daemon answers,
            // because a create can be refused.
            Local::New => self.start_new_session(),
            // `/fork` lists the recorded messages this session can branch
            // from; the daemon does the fork and the client follows the child.
            Local::Fork => self.open_forks(),
            // `/skills` shows the list the harness reports: the rows it already
            // knows are drawn at once, and the answer to this request replaces
            // them when it comes.
            Local::Skills => self.open_skills(),
            Local::Stats => Some(Action::Stats),
            Local::Session => self.run_session(arguments),
            Local::Tools => self.open_tools(),
            Local::Mcp => {
                if self.disconnected {
                    self.warn(crate::i18n::detail(
                        self.language,
                        crate::i18n::DetailKey::McpDisconnected,
                    ));
                    return None;
                }
                Some(Action::Runtime {
                    command: horon_agent_sdk::RuntimeCommand::Mcp,
                    arguments: arguments
                        .splitn(2, char::is_whitespace)
                        .map(str::trim)
                        .filter(|argument| !argument.is_empty())
                        .map(str::to_owned)
                        .collect(),
                })
            }
            Local::Settings => self.open_settings(),
            Local::Timezone => self.run_timezone(arguments),
            // `/side` asks a read-only child of this conversation a question.
            // Nothing leaves the client until the question is non-empty.
            Local::Side => self.run_side(arguments),
            // `/links` reads the answers already on screen. Opening one is the
            // reader's own enter in the list, so this arm answers itself and
            // sends nothing to the harness.
            Local::Links => {
                self.open_links();
                None
            }
            // `/jobs` reads the live list from the daemon: a job that started
            // or ended on another client is not in this transcript.
            Local::Jobs => self.open_jobs(),
            // `/resume` lists main sessions when no id is given and
            // moves to the session itself when one is.
            Local::Resume => {
                let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleResume);
                self.change_session("resume", title, arguments)
            }
            Local::Archived => self.open_archived_sessions(),
            Local::Rename => self.rename_session(arguments),
            // `/swarm` opens this session's children; an argument after it still
            // reaches the harness's own report, so the built-in takes the bare
            // name rather than the command.
            Local::Swarm => self.run_swarm(arguments),
            // A note is the reader's own text about a message: it never joins
            // the conversation or a request, so this arm answers entirely in
            // the client except when it asks which noted sessions are gone.
            Local::Note => self.run_note(arguments),
            // A pin is a client-local preference too: the attached session
            // when no id is typed, the id otherwise. Nothing is sent.
            Local::Pin => self.run_pin(arguments, true),
            Local::Unpin => self.run_pin(arguments, false),
            // `!command` and `!!command` are resolved by the registry, never
            // by a slash name, and are run by this client alone.
            Local::Shell => {
                self.run_local_shell(arguments, false);
                None
            }
            Local::ShellExcluded => {
                self.run_local_shell(arguments, true);
                None
            }
            // Neither asks the harness for anything: a recording is a local
            // file, and a replay is local playback over it.
            Local::Record => {
                self.run_record(arguments);
                None
            }
            // `/export` names a destination and nothing else: the document is
            // rendered by the harness from its redacted projection, so the
            // client only carries the path. Accept an optional leading `--html`
            // flag so `/export --html <path>` matches the CLI instead of
            // creating a literal `--html/` directory in the workspace.
            Local::Export => {
                let raw = arguments.trim();
                let path = raw
                    .strip_prefix("--html")
                    .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                    .map(str::trim)
                    .unwrap_or(raw);
                if path.is_empty() || path.starts_with('-') {
                    self.warn(crate::i18n::screen(
                        self.language,
                        crate::i18n::ScreenKey::NoticeExportUsage,
                    ));
                    None
                } else {
                    let path = crate::recording::expand_path(path);
                    Some(Action::Export(path.to_string_lossy().into_owned()))
                }
            }
            Local::Replay => {
                self.run_replay(arguments);
                None
            }
            // `/queue` opens the list of messages waiting for the running turn
            // to end; nothing about them is sent from here.
            Local::Queue => self.open_queue(),
            // Nothing is sent from here: the bridge reads which run failed from
            // the daemon and asks it to continue that run.
            Local::Retry => self.retry_turn(),
            // `/todo` opens the complete stored list of the attached session.
            // It reads what the passive panel already holds; no request leaves
            // the client until a key asks to change an item.
            Local::Todo => self.open_todos(),
            // `/diff` and `/commit` describe this machine's git state for the
            // session's workspace. Both refuse a session that works elsewhere,
            // and the commit needs a review of the staged set before it runs.
            Local::Diff => self.run_diff(arguments),
            Local::Commit => self.run_commit(arguments),
            // `/voice` is entirely local: consent, capture, recognition and
            // playback stay in this client, and recognized text is inserted as
            // a draft rather than sent.
            Local::Voice => {
                self.run_voice(arguments);
                None
            }
            Local::Live => {
                self.run_live_voice(arguments);
                None
            }
            // Install in the background without leaving this session.
            Local::Update => {
                self.run_update();
                None
            }
            Local::Language => self.run_language(arguments),
        }
    }

    /// `/artifact`: list this session's retained artifacts, or open one as a copy.
    ///
    /// The connection decides first: only the client's own harness has a store
    /// on this machine, so a session behind an explicit socket or a remote
    /// bridge is refused by the store access itself, before any file is looked
    /// at. Then only the attached session's store is reachable, and only through
    /// an address [`crate::artifact::parse`] reads as an id. A URL, a path or a
    /// session-prefixed line is refused here, before the store is listed or the
    /// terminal is given up, so a typo cannot become a local read of a file this
    /// client has no business opening. A missing artifact is refused the same
    /// way: the action carries a resolved path or nothing.
    fn run_artifact(&mut self, arguments: &str) -> Option<Action> {
        let lang = self.language;
        let warn_refusal = |refusal: crate::artifact::Refusal| {
            crate::i18n::detail(lang, crate::i18n::DetailKey::ArtifactPrefix)
                .replace("{reason}", &refusal.message_in(lang))
        };
        let Some(session) = self.session_id.clone() else {
            self.warn(warn_refusal(crate::artifact::Refusal::NoSession));
            return None;
        };
        // The store access checks `workspace_is_local` itself: an explicit
        // socket or a remote bridge can report an id that coincides with a local
        // one, and the store function is what refuses to read this machine's
        // disk for it. The same evidence #500 uses for local workspace paths.
        if arguments.trim().is_empty() {
            match crate::artifact::entries(&self.artifacts_dir, &session, self.workspace_is_local) {
                Ok(entries) if entries.is_empty() => {
                    self.transcript
                        .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::ArtifactEmpty));
                }
                Ok(entries) => self
                    .transcript
                    .push_notice(artifact_listing(lang, &entries, &self.symbols)),
                Err(refusal) => self.warn(warn_refusal(refusal)),
            }
            return None;
        }
        match crate::artifact::parse(arguments) {
            Ok(id) => match crate::artifact::resolve(&self.artifacts_dir, &session, id, self.workspace_is_local) {
                Ok(path) => Some(Action::OpenArtifact(path)),
                Err(refusal) => {
                    self.warn(warn_refusal(refusal));
                    None
                }
            },
            Err(refusal) => {
                self.warn(warn_refusal(refusal));
                None
            }
        }
    }

    /// `/links`: the http(s) URLs in the newest assistant answers.
    ///
    /// The list is built from what the transcript already holds, so nothing is
    /// fetched and the model is not asked again. The newest answer comes first,
    /// because that is the one a reader just read.
    pub(crate) fn open_links(&mut self) {
        let urls: Vec<String> = {
            let answers = self.transcript.recent_assistant_text(LINK_ANSWERS);
            let mut urls: Vec<String> = Vec::new();
            for text in answers {
                for url in links::extract(text) {
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
            }
            urls
        };
        let empty = crate::i18n::screen(self.language, crate::i18n::ScreenKey::PickerEmptyLinks);
        if urls.is_empty() {
            self.transcript.push_notice(empty);
            return;
        }
        let open_hint = crate::i18n::action(self.language, crate::i18n::ActionKey::LinksPreviewOpen);
        let rows = urls
            .into_iter()
            .map(|url| Row::new(url.clone(), url.clone()).with_preview(vec![url, open_hint.to_string()]))
            .collect();
        let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleLinks);
        self.picker = Some(Picker::new(Kind::Links, title, rows, empty).with_language(self.language));
    }

    /// Point the command registry at the working directory and read the files.
    pub fn reload_commands(&mut self) {
        let cwd = self.cwd.clone();
        if self.commands.sync(cwd.as_deref().map(std::path::Path::new)) {
            for warning in self.commands.take_warnings() {
                self.warn(format!("commands: {warning}"));
            }
        }
    }

    /// Re-read the command directories when a file's stamp moved, reporting
    /// whether anything reached the screen.
    pub fn tick_commands(&mut self) -> bool {
        if !self.commands.tick() {
            return false;
        }
        for warning in self.commands.take_warnings() {
            self.warn(format!("commands: {warning}"));
        }
        true
    }

    /// Check the command directories immediately (used when an OS file watcher
    /// reported a change), reporting whether anything reached the screen.
    pub fn check_commands_now(&mut self) -> bool {
        if !self.commands.check_now() {
            return false;
        }
        for warning in self.commands.take_warnings() {
            self.warn(format!("commands: {warning}"));
        }
        true
    }
}

/// Rows a `/artifact` listing prints before it summarizes the rest.
///
/// A session's store is capped in bytes, not in entries, so a long run of small
/// artifacts could otherwise fill the pane with names and push the conversation
/// off the screen.
const ARTIFACT_ROWS: usize = 20;

/// The text `/artifact` prints: one row per artifact, newest last.
fn artifact_listing(
    lang: crate::i18n::Language,
    entries: &[crate::artifact::Stored],
    symbols: &crate::theme::Symbols,
) -> String {
    let mut lines = Vec::with_capacity(entries.len().min(ARTIFACT_ROWS) + 2);
    lines.push(crate::i18n::detail(lang, crate::i18n::DetailKey::ArtifactListHeader).to_string());
    for entry in entries.iter().take(ARTIFACT_ROWS) {
        lines.push(format!(
            "  {:>4}  {:>9}  {}",
            entry.id,
            size_text(entry.bytes),
            entry.tool
        ));
    }
    if entries.len() > ARTIFACT_ROWS {
        let more = crate::i18n::detail(lang, crate::i18n::DetailKey::ArtifactListMore)
            .replace("{n}", &(entries.len() - ARTIFACT_ROWS).to_string());
        lines.push(crate::look::adapt_chrome(&more, symbols).into_owned());
    }
    lines.join("\n")
}

/// A size in the unit a list can compare at a glance.
fn size_text(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes / KIB)
    } else {
        format!("{bytes:.0} B")
    }
}

impl App {
    /// `/voice`: consent, local dictation and local playback, all inside this
    /// client.
    pub(crate) fn run_voice(&mut self, arguments: &str) {
        let arguments = arguments.trim();
        let lang = self.language;
        match arguments {
            "" => self.toggle_voice(),
            "consent" => {
                self.voice.give_consent();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceConsentRecorded));
            }
            "forget" => {
                self.voice.forget();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceConsentForgotten));
            }
            "stop" => self.stop_voice(),
            "cancel" => {
                self.voice.abandon();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceCancelled));
            }
            "read" => self.read_voice(),
            "status" => {
                let status = self.voice.status_in(lang);
                self.transcript.push_notice(status);
            }
            "say" => self.say_voice(""),
            other if other.starts_with("say") && other[3..].starts_with(char::is_whitespace) => {
                self.say_voice(&other[3..]);
            }
            _ => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceUsage)),
        }
    }

    /// The key and `/voice` share one toggle: start, finish, cancel, or stop
    /// playback, whichever the phase calls for.
    pub(crate) fn toggle_voice(&mut self) {
        let lang = self.language;
        match self.voice.phase() {
            Phase::Idle => match self.voice.start_recording() {
                Start::Started => {
                    let key = match self.bindings.first_key(crate::keys::ids::APP_VOICE) {
                        Some(key) => crate::i18n::session(lang, crate::i18n::SessionKey::VoiceStopKeyOrCommand)
                            .replace("{key}", &key.to_string()),
                        None => crate::i18n::session(lang, crate::i18n::SessionKey::VoiceStopCommandOnly).to_string(),
                    };
                    self.transcript.push_notice(
                        crate::i18n::session(lang, crate::i18n::SessionKey::VoiceRecordingHint).replace("{key}", &key),
                    );
                }
                Start::NeedsConsent => self
                    .transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceConsentPrompt)),
                Start::Unavailable(problem) => self.transcript.push_notice(format!("voice: {problem}")),
                Start::Busy(phase) => {
                    self.transcript.push_notice(
                        crate::i18n::session(lang, crate::i18n::SessionKey::VoiceAlreadyRunning)
                            .replace("{phase}", phase.label_in(lang)),
                    );
                }
            },
            Phase::Recording => {
                self.voice.stop_recording();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceRecognizing));
            }
            Phase::Transcribing => {
                self.voice.abandon();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceCancelled));
            }
            Phase::Speaking => {
                self.voice.abandon();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoicePlaybackStopped));
            }
        }
    }

    /// `/voice stop`: finish a capture, or stop playback.
    fn stop_voice(&mut self) {
        let lang = self.language;
        match self.voice.phase() {
            Phase::Recording => {
                self.voice.stop_recording();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceRecognizing));
            }
            Phase::Transcribing => {
                self.voice.abandon();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceCancelled));
            }
            Phase::Speaking => {
                self.voice.abandon();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoicePlaybackStopped));
            }
            Phase::Idle => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceNothingRunning)),
        }
    }

    /// `esc`: put down whatever is running, keeping the draft as it was.
    pub(crate) fn cancel_voice(&mut self) {
        if self.voice.phase() == Phase::Idle {
            return;
        }
        let speaking = self.voice.phase() == Phase::Speaking;
        self.voice.abandon();
        let key = if speaking {
            crate::i18n::DetailKey::VoicePlaybackStopped
        } else {
            crate::i18n::DetailKey::VoiceCancelled
        };
        self.transcript.push_notice(crate::i18n::detail(self.language, key));
    }

    /// `/voice say <text>`.
    fn say_voice(&mut self, text: &str) {
        let lang = self.language;
        let text = text.trim();
        if text.is_empty() {
            self.transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceSayNeedsText));
            return;
        }
        match self.voice.start_playback(text) {
            Start::Started => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceSpeakingLocally)),
            Start::Unavailable(problem) => self.transcript.push_notice(format!("voice: {problem}")),
            Start::Busy(phase) => {
                self.transcript.push_notice(
                    crate::i18n::session(lang, crate::i18n::SessionKey::VoiceAlreadyRunningStopFirst)
                        .replace("{phase}", phase.label_in(lang)),
                );
            }
            Start::NeedsConsent => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::VoiceConsentPrompt)),
        }
    }

    /// `/voice read`: speak the newest answer, without asking the model again.
    fn read_voice(&mut self) {
        let answer = self.transcript.recent_assistant_text(1).next().map(str::to_string);
        match answer {
            Some(answer) if !answer.trim().is_empty() => self.say_voice(&answer),
            _ => self.transcript.push_notice(crate::i18n::detail(
                self.language,
                crate::i18n::DetailKey::VoiceNoAnswerToRead,
            )),
        }
    }

    /// Collect a finished capture or playback, returning whether anything
    /// reached the screen.
    pub(crate) fn tick_voice(&mut self) -> bool {
        // Consent is for the session that gave it. A lost connection ends that
        // session, so the microphone is no longer allowed until the user asks
        // again; `forget` also stops whatever was running.
        if self.disconnected && (self.voice.consent_given() || self.voice.phase() != Phase::Idle) {
            self.voice.forget();
        }
        let outcomes = self.voice.poll();
        if outcomes.is_empty() {
            return false;
        }
        for outcome in outcomes {
            self.apply_voice(outcome);
        }
        true
    }

    /// Put one finished activity on screen: a draft edit or a notice.
    pub(crate) fn apply_voice(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Draft(text) => self.insert_voice_text(&text),
            Outcome::Notice(message) => self.transcript.push_notice(format!("voice: {message}")),
        }
    }

    /// Insert recognized text at the caret as a draft, never as a message.
    fn insert_voice_text(&mut self, text: &str) {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            self.transcript.push_notice(crate::i18n::detail(
                self.language,
                crate::i18n::DetailKey::VoiceNoSpeechRecognized,
            ));
            return;
        }
        if self.voice_separator(cleaned) {
            self.input.insert_text(" ");
        }
        self.input.insert_text(cleaned);
        let words = cleaned.split_whitespace().count();
        let key = if words == 1 {
            crate::i18n::SessionKey::VoiceWordsInsertedOne
        } else {
            crate::i18n::SessionKey::VoiceWordsInsertedMany
        };
        self.transcript
            .push_notice(crate::i18n::session(self.language, key).replace("{words}", &words.to_string()));
    }

    /// Whether an insertion needs a space so it does not join the word before
    /// the caret.
    fn voice_separator(&self, next: &str) -> bool {
        let text = self.input.text();
        let cursor = self.input.cursor();
        if cursor == 0 {
            return false;
        }
        let before = text.chars().nth(cursor - 1);
        let after = next.chars().next();
        match (before, after) {
            (Some(before), Some(after)) => {
                !before.is_whitespace() && !after.is_whitespace() && !",.;:!?)]}".contains(after)
            }
            _ => false,
        }
    }

    /// The hint under the draft while voice is doing something.
    pub(crate) fn voice_hint(&self) -> Option<String> {
        match self.voice.phase() {
            Phase::Idle => None,
            Phase::Recording => {
                use horon_agent_tool_types::Language as L;
                let key = self.bindings.first_key(crate::keys::ids::APP_VOICE);
                let line = match (self.language, key) {
                    (L::En, Some(key)) => {
                        format!("voice: recording; {key} or /voice stop finishes, esc cancels (2 minute limit)")
                    }
                    (L::En, None) => "voice: recording; /voice stop finishes, esc cancels (2 minute limit)".to_string(),
                    (L::Ko, Some(key)) => {
                        format!("음성: 녹음 중; {key} 또는 /voice stop으로 마침, esc 취소 (최대 2분)")
                    }
                    (L::Ko, None) => "음성: 녹음 중; /voice stop으로 마침, esc 취소 (최대 2분)".to_string(),
                    (L::Jp, Some(key)) => {
                        format!("音声: 録音中; {key} または /voice stop で終了、esc でキャンセル (最大2分)")
                    }
                    (L::Jp, None) => "音声: 録音中; /voice stop で終了、esc でキャンセル (最大2分)".to_string(),
                    (L::Zh, Some(key)) => format!("语音: 录音中; 按 {key} 或 /voice stop 结束，esc 取消 (最长2分钟)"),
                    (L::Zh, None) => "语音: 录音中; /voice stop 结束，esc 取消 (最长2分钟)".to_string(),
                    (L::Es, Some(key)) => {
                        format!("voz: grabando; {key} o /voice stop termina, esc cancela (límite 2 min)")
                    }
                    (L::Es, None) => "voz: grabando; /voice stop termina, esc cancela (límite 2 min)".to_string(),
                };
                Some(line)
            }
            Phase::Transcribing => {
                Some(crate::i18n::session(self.language, crate::i18n::SessionKey::VoiceHintRecognizing).to_string())
            }
            Phase::Speaking => {
                Some(crate::i18n::session(self.language, crate::i18n::SessionKey::VoiceHintSpeaking).to_string())
            }
        }
    }

    /// `/live`: opt-in real-time voice session adapter with explicit capture and text fallback.
    pub(crate) fn run_live_voice(&mut self, arguments: &str) {
        let arguments = arguments.trim();
        let lang = self.language;
        match arguments {
            "" => self.toggle_live_voice(),
            "consent" => {
                self.voice.live.give_consent();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveConsentRecorded));
            }
            "forget" => {
                self.voice.live.forget();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveConsentForgotten));
            }
            "start" => self.start_live_voice(),
            "talk" | "capture" => self.begin_live_capture(),
            "end" | "commit" => self.end_live_capture(true),
            "stop" => {
                self.voice.live.stop();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveStopped));
            }
            "leave" | "off" | "exit" => {
                self.voice.live.leave();
                self.transcript
                    .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveLeft));
            }
            "reconnect" => match self.voice.live.reconnect() {
                Ok(gen_id) => self.transcript.push_notice(
                    crate::i18n::session(lang, crate::i18n::SessionKey::LiveReconnectingAdapter)
                        .replace("{gen}", &gen_id.to_string()),
                ),
                Err(reason) => self.transcript.push_notice(format!("live voice: {reason}")),
            },
            "status" => {
                let status = self.voice.live.status_in(lang);
                self.transcript.push_notice(status);
            }
            _ => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveUsage)),
        }
    }

    /// Toggle opt-in live voice: start session, open capture, or commit active capture.
    pub(crate) fn toggle_live_voice(&mut self) {
        match self.voice.live.phase() {
            LivePhase::Idle => self.start_live_voice(),
            LivePhase::Ready => self.begin_live_capture(),
            LivePhase::Capturing => self.end_live_capture(true),
            LivePhase::Connecting | LivePhase::Reconnecting => self.transcript.push_notice(
                crate::i18n::session(self.language, crate::i18n::SessionKey::LiveConnectingCancelHint)
                    .replace("{phase}", self.voice.live.phase().label_in(self.language)),
            ),
        }
    }

    fn start_live_voice(&mut self) {
        let lang = self.language;
        match self.voice.live.start() {
            LiveStart::Started => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveConnecting)),
            LiveStart::NeedsConsent => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveConsentPrompt)),
            LiveStart::AlreadyActive(phase) => self.transcript.push_notice(
                crate::i18n::session(lang, crate::i18n::SessionKey::LiveAlreadyActive)
                    .replace("{phase}", phase.label_in(lang)),
            ),
            LiveStart::Fallback(reason) => self.transcript.push_notice(format!("live voice: {reason}")),
        }
    }

    fn begin_live_capture(&mut self) {
        match self.voice.live.begin_capture() {
            Ok(_) => self.transcript.push_notice(crate::i18n::detail(
                self.language,
                crate::i18n::DetailKey::LiveCapturing,
            )),
            Err(reason) => self.transcript.push_notice(format!("live voice: {reason}")),
        }
    }

    fn end_live_capture(&mut self, commit: bool) {
        let lang = self.language;
        match self.voice.live.end_capture(commit) {
            Ok(()) if commit => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveCaptureFinishing)),
            Ok(()) => self
                .transcript
                .push_notice(crate::i18n::detail(lang, crate::i18n::DetailKey::LiveCaptureDiscarded)),
            Err(reason) => self.transcript.push_notice(format!("live voice: {reason}")),
        }
    }

    /// `esc` while live capturing: retire the capture cleanly without submitting.
    pub(crate) fn cancel_live_voice(&mut self) {
        if self.voice.live.phase() != LivePhase::Capturing {
            return;
        }
        drop(self.voice.live.end_capture(false));
        self.transcript.push_notice(crate::i18n::detail(
            self.language,
            crate::i18n::DetailKey::LiveCaptureCancelled,
        ));
    }

    /// Drain live voice adapter events, retiring consent/captures if disconnected.
    pub(crate) fn tick_live_voice(&mut self) -> bool {
        if self.disconnected {
            self.voice.live.clear_pending_send();
            if self.voice.live.consent_given() || self.voice.live.phase() != LivePhase::Idle {
                self.voice.live.forget();
            }
        }
        let outcomes = self.voice.live.poll();
        if outcomes.is_empty() {
            return false;
        }
        for outcome in outcomes {
            match outcome {
                LiveOutcome::Submit(text) => {
                    if let Some(Action::Send(queued_text)) = self.send_or_queue(text, None) {
                        self.voice.live.set_pending_send(queued_text);
                    }
                }
                LiveOutcome::Notice(message) => self.transcript.push_notice(message),
                LiveOutcome::Fallback(reason) => {
                    self.transcript.push_notice(
                        crate::i18n::session(self.language, crate::i18n::SessionKey::LiveFallbackTextActive)
                            .replace("{reason}", &reason),
                    );
                }
            }
        }
        true
    }

    /// Footer hint while opt-in live audio mode is active.
    pub(crate) fn live_voice_hint(&self) -> Option<String> {
        match self.voice.live.phase() {
            LivePhase::Idle => None,
            LivePhase::Connecting => {
                Some(crate::i18n::session(self.language, crate::i18n::SessionKey::LiveHintConnecting).to_string())
            }
            LivePhase::Reconnecting => {
                Some(crate::i18n::session(self.language, crate::i18n::SessionKey::LiveHintReconnecting).to_string())
            }
            LivePhase::Ready => {
                Some(crate::i18n::session(self.language, crate::i18n::SessionKey::LiveHintReady).to_string())
            }
            LivePhase::Capturing => {
                Some(crate::i18n::session(self.language, crate::i18n::SessionKey::LiveHintCapturing).to_string())
            }
        }
    }
}
