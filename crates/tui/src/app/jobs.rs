//! `/jobs`: the background work this session is still running, and the one
//! cancellation the list offers.
//!
//! The list is a live read, never a replay of the transcript: a client that
//! reattached after a disconnect asks the daemon what survived instead of
//! guessing from the output notices it saw. Every row the daemon reports is
//! running, so the second column says `kind · running`; a job that ends leaves
//! the next answer rather than lingering as a memory of itself.
//!
//! `delete` cancels the selected row, and only a background terminal: the
//! request names one tool call, so the session and every other job keep
//! running. A tool-call row is listed but refused here, because the daemon
//! answers such a request with `not_cancellable`, and a refusal the client can
//! predict is better said than sent.

use crossterm::event::{KeyCode, KeyEvent};

use super::{Action, App};
use crate::overlays::picker::{Kind, Outcome, Picker, Row};
use crate::sdk_bridge::BackgroundJobRow;

/// Output lines a row's preview shows, within what the bridge already keeps.
const OUTPUT_LINES: usize = 4;

/// Longest command line a row keeps.
const LABEL_CHARS: usize = 80;

/// Longest field a preview line keeps.
const FIELD_CHARS: usize = 160;

impl App {
    /// `/jobs`: ask the daemon what this session is running.
    ///
    /// The list opens empty rather than from a remembered answer: a job may
    /// have ended, or started on another client, since the last read, and a
    /// stale row would offer a cancellation that can only be refused.
    pub(crate) fn open_jobs(&mut self) -> Option<Action> {
        let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleJobs);
        let empty = crate::i18n::screen(self.language, crate::i18n::ScreenKey::PickerEmptyJobs);
        self.picker = Some(Picker::loading(Kind::Jobs, title, empty).with_language(self.language));
        Some(Action::BackgroundJobs)
    }

    /// The daemon's answer: it replaces the list, and the open list with it.
    ///
    /// A list the client is not showing replaces the state anyway, so a
    /// cancellation answered after the picker closed still updates the rows
    /// without opening a list nobody asked for.
    pub fn show_jobs(&mut self, jobs: Vec<BackgroundJobRow>) {
        self.background_jobs = jobs;
        let rows = self.job_rows();
        self.fill(Kind::Jobs, rows);
    }

    /// One cancellation's verdict, and the list as it stands after it.
    ///
    /// A refusal is the daemon's own reason, and a refresh that could not be
    /// read is not the cancellation's failure: the verdict still shows, the
    /// rows already on screen stay, and the failure explains why they may be
    /// stale.
    pub fn job_cancelled(
        &mut self,
        call_id: &str,
        accepted: bool,
        reason: Option<&str>,
        jobs: Result<Vec<BackgroundJobRow>, horon_agent_sdk::Error>,
    ) {
        let lang = self.language;
        if accepted {
            self.transcript.push_notice(
                crate::i18n::action(lang, crate::i18n::ActionKey::JobsCancelling).replace("{call_id}", call_id),
            );
        } else {
            let refusal = refusal_text(lang, reason);
            self.transcript.push_notice(
                crate::i18n::action(lang, crate::i18n::ActionKey::JobsCancelFailed)
                    .replace("{call_id}", call_id)
                    .replace("{refusal}", &refusal),
            );
        }
        match jobs {
            Ok(jobs) => self.show_jobs(jobs),
            Err(error) => self.warn(
                crate::i18n::action(lang, crate::i18n::ActionKey::JobsRefreshFailed)
                    .replace("{error}", &error.to_string()),
            ),
        }
    }

    /// One keystroke inside the job list.
    ///
    /// The list is the generic one with one key of its own: `delete` cancels
    /// the selected terminal. `enter` is not a choice — the rows describe work
    /// rather than offer a value — so it changes nothing and the list stays
    /// open. Everything else is the list's own filter and movement, and `esc`
    /// closes without cancelling anything.
    pub(crate) fn job_panel_key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => {
                self.picker = None;
                None
            }
            KeyCode::Enter => None,
            KeyCode::Delete => self.cancel_selected_job(),
            _ => {
                let mut picker = self.picker.take()?;
                if picker.on_key(key) == Outcome::Handled {
                    self.picker = Some(picker);
                }
                None
            }
        }
    }

    /// Forget the jobs of a session the client is leaving.
    ///
    /// A call id is only meaningful in the session that started it, so neither
    /// the rows nor an open list may survive a switch.
    pub(crate) fn clear_background_jobs(&mut self) {
        self.background_jobs.clear();
        if self.picker.as_ref().is_some_and(|picker| picker.kind() == Kind::Jobs) {
            self.picker = None;
        }
    }

    /// The action that cancels the selected job, when it can be cancelled.
    fn cancel_selected_job(&mut self) -> Option<Action> {
        let (label, index) = {
            let picker = self.picker.as_ref()?;
            let row = picker.selected_row()?;
            let index = match row.value.parse::<usize>() {
                Ok(index) => index,
                // The value is this module's own row index; a value that is not
                // one cannot name a job, so the key changes nothing.
                Err(_) => return None,
            };
            (row.label.clone(), index)
        };
        let job = self.background_jobs.get(index)?;
        // Read before the refusal below: a warning changes the transcript, and
        // the row's borrow cannot stay alive across it.
        let call_id = job.call_id.clone();
        let cancellable = job.cancellable();
        if !cancellable {
            self.warn(
                crate::i18n::action(self.language, crate::i18n::ActionKey::JobsNotTerminal).replace("{label}", &label),
            );
            return None;
        }
        Some(Action::CancelBackgroundTerminal(call_id))
    }

    /// The rows the list draws, in the order the daemon reported them.
    fn job_rows(&self) -> Vec<Row> {
        self.background_jobs
            .iter()
            .enumerate()
            .map(|(index, job)| {
                // The value is the row's place in `background_jobs`, not the
                // call id: the selection has to name the job even when two
                // jobs share a command line.
                Row::new(job_label(job), index.to_string())
                    .with_detail(crate::i18n::session_format::format_job_detail(&job.kind, self.language))
                    .with_preview(job_preview(job, self.language))
                    .with_search(job_search(job))
            })
            .collect()
    }
}

/// What the daemon's refusal means, in a sentence rather than a code.
fn refusal_text(lang: horon_agent_tool_types::Language, reason: Option<&str>) -> String {
    use crate::i18n::{ActionKey, action};
    match reason {
        Some("unknown") => action(lang, ActionKey::JobsRefusalUnknown).to_string(),
        Some("final") => action(lang, ActionKey::JobsRefusalFinal).to_string(),
        Some("not_cancellable") => action(lang, ActionKey::JobsRefusalNotCancellable).to_string(),
        Some(other) if !other.trim().is_empty() => other.trim().to_string(),
        _ => action(lang, ActionKey::JobsRefusalDefault).to_string(),
    }
}

/// What a row reads as: the command when the daemon named one, else its task.
fn job_label(job: &BackgroundJobRow) -> String {
    let text = match &job.command {
        Some(command) if !command.is_empty() => command.as_str(),
        _ => &job.task_id,
    };
    cut(text, LABEL_CHARS)
}

/// The lines the preview pane shows while this row is selected.
///
/// Kind, state and the ids share one line, and the output keeps at most the
/// four lines the pane has room for, so the last line — the key that acts on
/// the row — is never the one cut off.
fn job_preview(job: &BackgroundJobRow, lang: horon_agent_tool_types::Language) -> Vec<String> {
    let command = job.command.as_deref().map(|cmd| cut(cmd, FIELD_CHARS));
    let cwd = job.cwd.as_deref().map(|dir| cut(dir, FIELD_CHARS));
    let call_id = cut(&job.call_id, LABEL_CHARS);
    let task_id = cut(&job.task_id, LABEL_CHARS);
    let mut lines = Vec::with_capacity(OUTPUT_LINES + 4);
    lines.extend(crate::i18n::session_format::format_job_meta_lines(
        &job.kind,
        command.as_deref(),
        cwd.as_deref(),
        &call_id,
        &task_id,
        lang,
    ));
    if job.output.is_empty() {
        lines.push(crate::i18n::action(lang, crate::i18n::ActionKey::JobsNoOutputYet).to_string());
    } else {
        for line in job.output.iter().take(OUTPUT_LINES) {
            lines.push(format!("  {line}"));
        }
    }
    let hint_key = if job.cancellable() {
        crate::i18n::ScreenKey::JobsHintCancel
    } else {
        crate::i18n::ScreenKey::JobsHintNoCancel
    };
    lines.push(crate::i18n::screen(lang, hint_key).to_string());
    lines
}

/// The lines the filter matches besides the label and the second column.
///
/// A call id and a task id are what a user copies out of a log to find the job
/// again; the command is matched through the label already.
fn job_search(job: &BackgroundJobRow) -> Vec<String> {
    vec![job.call_id.clone(), job.task_id.clone()]
}

/// The first `limit` characters of a value, with ANSI escape sequences and
/// control characters removed.
///
/// The command, the directory and the output all come from the daemon and are
/// drawn as text: a control character left in one could reach the terminal.
fn cut(text: &str, limit: usize) -> String {
    let stripped = crate::look::strip_ansi_escapes(text);
    stripped
        .chars()
        .filter(|character| !character.is_control())
        .take(limit)
        .collect()
}
