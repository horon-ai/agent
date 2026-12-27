//! The `/settings` screen, generated from the settings registry.
//!
//! No setting is listed by hand here. Rows come from
//! [`crate::settings::registry::REGISTRY`], grouped by the `ui.tab` and
//! `ui.group` each declaration carries, so a key added there appears on the
//! next start with the widget its [`SettingKind`] implies. Values and their
//! provenance are read from a [`Settings`] snapshot the caller refreshes, and
//! a confirmed change leaves as a [`SettingChange`] for the event loop to write
//! through [`crate::settings::Reloader::save_global`]. The overlay never writes
//! a file itself, which keeps the write and the re-apply in one place.
//!
//! Two tabs are not built from the registry. `Memory` lists the daemon-owned
//! settings this client may change (`DAEMON_EDITABLE`); a confirmed value leaves
//! as a runtime command, and the row keeps the choice until the daemon reports
//! it back. `Daemon` lists the values the daemon reports through
//! `get_effective_settings`, which this client can only read: its rows carry no
//! widget, `Enter` does nothing there, and `r` asks for a fresh read, so a
//! screen that is mostly editable stays honest about the part that is not.
//!
//! `/` opens a search line that narrows the rows to the ones whose label, key
//! or description contains what was typed, across every tab: the header moves
//! to the tab of the row the selection lands on. The query is screen state
//! only, so typing one never writes a settings file, and `esc` clears it before
//! it closes the screen. A query in force covers the declared rows and takes
//! the screen off the daemon tab, whose rows the client does not name.

mod daemon;
mod draw;

pub use self::draw::{MIN_HEIGHT, MIN_WIDTH, draw, panel};

use std::borrow::Cow;
use std::cell::Cell;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_tool_types::Language;

use crate::i18n;
use crate::settings::{self, DaemonRow, DaemonSettings, Provenance, SettingKind, SettingSpec, SettingValue, Settings};

/// The id whose values are theme files rather than an enum.
const THEME_ID: &str = "theme";

/// The tab listing the daemon's own values, which this client only reads.
pub const DAEMON_TAB: &str = "Daemon";

/// A confirmed change the event loop must write and re-apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    /// The registry id the change applies to.
    pub id: &'static str,
    /// The value the user chose.
    pub value: SettingValue,
}

/// One row of the overlay: a declared setting and the value in force.
#[derive(Debug, Clone)]
pub struct Row {
    /// The registry id, which is also the settings-file path.
    pub id: &'static str,
    /// The declaration the row's widget comes from.
    pub spec: &'static SettingSpec,
    /// The value in force when the snapshot was taken.
    pub value: SettingValue,
    /// The layer that supplied the value.
    pub provenance: Provenance,
}

impl Row {
    /// Where this row's value came from, as one line.
    pub fn source(&self) -> String {
        self.provenance.label()
    }

    /// The value as it appears on the row.
    pub fn text(&self) -> String {
        self.value_cow().into_owned()
    }

    pub(super) fn value_cow(&self) -> Cow<'_, str> {
        match &self.value {
            SettingValue::Bool(value) => Cow::Borrowed(if *value { "true" } else { "false" }),
            SettingValue::Str(value) => Cow::Borrowed(value.as_str()),
            SettingValue::Number(value) => Cow::Owned(value.to_string()),
            SettingValue::List(items) => match items.as_slice() {
                [] => Cow::Borrowed(""),
                [single] => Cow::Borrowed(single.as_str()),
                _ => Cow::Owned(items.join(", ")),
            },
        }
    }

    pub(super) fn source_cow(&self) -> Cow<'static, str> {
        match &self.provenance {
            Provenance::Default => Cow::Borrowed("  default"),
            Provenance::Flag => Cow::Borrowed("  command line"),
            _ => Cow::Owned(format!("  {}", self.provenance)),
        }
    }
}

/// What one keystroke asked the caller to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The overlay consumed the key.
    Handled,
    /// Esc in the browse mode: close the overlay.
    Closed,
    /// A pick-list choice is highlighted: show it without saving it.
    Preview(SettingChange),
    /// Esc closed a previewing pick list: put the saved value back.
    PreviewCancel,
    /// A widget was confirmed; write and re-apply this value.
    Change(SettingChange),
    /// A daemon-owned value was confirmed; ask the daemon to change it.
    DaemonChange(SettingChange),
    /// `r` on the daemon tab: ask the harness for the values again.
    Reload,
}

/// The editing state of the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    /// Moving between rows and tabs.
    Browse,
    /// Typing the search line, which narrows the rows and edits no value.
    Search,
    /// Reading the selected setting without entering an editor.
    Details { top: Cell<usize> },
    /// Choosing from a closed list.
    Pick { choices: Vec<String>, index: usize },
    /// Editing one line of text.
    Edit { buffer: String, error: Option<String> },
}

/// The `/settings` overlay.
pub struct SettingsOverlay {
    tabs: Vec<&'static str>,
    tab: usize,
    row: usize,
    rows: Vec<Row>,
    tab_rows: Vec<usize>,
    mode: Mode,
    /// What the search line holds. Empty means no filter is applied, so the
    /// rows are the selected tab's.
    query: String,
    /// The daemon values, as last reported, and why there are none.
    daemon: DaemonSettings,
    /// The selected row of the daemon tab, which is not a registry row.
    daemon_row: usize,
    /// Latest daemon write result, shown inside the overlay.
    pub(super) notice: Option<String>,
    themes_dir: PathBuf,
    theme_choices: Vec<String>,
    /// Active UI language used when rendering tabs, labels, descriptions and footers.
    lang: Language,
    /// Host device language resolved for `language = "auto"` display.
    detected_language: Language,
}

impl SettingsOverlay {
    /// An overlay listing the built-in themes plus the `*.json` files in
    /// `themes_dir`, initialized with default settings.
    pub fn new(themes_dir: PathBuf) -> Self {
        Self::with_settings(themes_dir, &Settings::defaults())
    }

    /// An overlay seeded directly from `settings`, reading `themes_dir` once.
    pub fn with_settings(themes_dir: PathBuf, settings: &Settings) -> Self {
        let mut overlay = Self {
            tabs: tab_names(),
            tab: 0,
            row: 0,
            rows: Vec::with_capacity(settings::registry::REGISTRY.len()),
            tab_rows: Vec::with_capacity(settings::registry::REGISTRY.len()),
            mode: Mode::Browse,
            query: String::new(),
            daemon: DaemonSettings::default(),
            daemon_row: 0,
            notice: None,
            themes_dir,
            theme_choices: Vec::new(),
            lang: Language::En,
            detected_language: Language::En,
        };
        overlay.refresh(settings);
        overlay
    }

    /// Active UI language of this overlay.
    pub fn language(&self) -> Language {
        self.lang
    }

    /// Device-detected language shown beside `auto` on the `language` row.
    pub fn detected_language(&self) -> Language {
        self.detected_language
    }

    /// Update the active UI language and device-detected language immediately.
    pub fn set_language(&mut self, lang: Language, detected_language: Language) {
        self.lang = lang;
        self.detected_language = detected_language;
        if !self.query.is_empty() {
            self.rebuild_tab();
        }
    }

    /// Replace the snapshot with the settings in force.
    ///
    /// The selection and an open editor survive, so a reload while the overlay
    /// is open does not move the row the user is looking at.
    pub fn refresh(&mut self, settings: &Settings) {
        self.rows.clear();
        self.rows.extend(settings::registry::REGISTRY.iter().map(|spec| Row {
            id: spec.id,
            spec,
            value: match settings.get(spec.id) {
                Some(entry) => entry.value.clone(),
                None => spec.default_value(),
            },
            provenance: settings.provenance(spec.id).cloned().unwrap_or(Provenance::Default),
        }));
        let daemon_rows: Vec<Row> = settings::registry::DAEMON_EDITABLE
            .iter()
            .chain(settings::registry::BACKEND_CONTROLS.iter())
            .map(|spec| daemon_row(&self.daemon, spec))
            .collect();
        self.rows.extend(daemon_rows);
        self.theme_choices = theme_choices(&self.themes_dir);
        self.rebuild_tab();
    }

    /// Replace the daemon snapshot, keeping the selection where it was.
    pub fn set_daemon(&mut self, daemon: DaemonSettings) {
        let key = self.selected_daemon().map(|row| row.key.clone());
        self.daemon = daemon;
        let retained = key
            .as_ref()
            .and_then(|key| self.daemon.rows().iter().position(|row| row.key == *key));
        self.daemon_row = retained.unwrap_or(0);
        if key.is_some() && retained.is_none() && matches!(self.mode, Mode::Details { .. }) {
            self.mode = Mode::Browse;
        }
        let daemon = &self.daemon;
        for row in &mut self.rows {
            if settings::registry::daemon_editable(row.id).is_some() {
                (row.value, row.provenance) = daemon_value(daemon, row.spec);
            }
        }
        if self.on_daemon_tab() && self.query.is_empty() {
            self.rebuild_tab();
        }
    }

    /// Show a daemon acknowledgement or refusal while Settings still owns the screen.
    pub(crate) fn notice(&mut self, text: String) {
        self.notice = Some(text);
    }

    /// Clear a previous notice, so a later success leaves no stale warning.
    pub(crate) fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// The tabs: the registry's own, the editable daemon tab, then the read-only one.
    pub fn tabs(&self) -> &[&'static str] {
        &self.tabs
    }

    /// Whether the selected tab is the daemon's own.
    pub fn on_daemon_tab(&self) -> bool {
        self.tab_name() == Some(DAEMON_TAB)
    }

    /// The daemon rows, which are drawn on their own tab.
    pub fn daemon(&self) -> &DaemonSettings {
        &self.daemon
    }

    /// The selected tab's name.
    pub fn tab_name(&self) -> Option<&'static str> {
        self.tabs.get(self.tab).copied()
    }

    /// The selected tab's rows, in registry order.
    ///
    /// Empty on the daemon tab, where the rows come from [`Self::daemon`] and
    /// none of them is a value this client can change. A search lists the
    /// registry's matches instead, so a row can come from a tab that is not
    /// the one last selected.
    pub fn rows(&self) -> Vec<&Row> {
        self.tab_rows.iter().filter_map(|index| self.rows.get(*index)).collect()
    }

    /// The daemon row the selection is on, when the daemon tab is open.
    pub fn selected_daemon(&self) -> Option<&DaemonRow> {
        if !self.on_daemon_tab() {
            return None;
        }
        self.daemon.rows().get(self.daemon_row)
    }

    /// The row the selection is on.
    pub fn selected(&self) -> Option<&Row> {
        self.tab_rows.get(self.row).and_then(|index| self.rows.get(*index))
    }

    /// The value shown for `id`, whichever tab it belongs to.
    pub fn value(&self, id: &str) -> Option<&SettingValue> {
        self.rows.iter().find(|row| row.id == id).map(|row| &row.value)
    }

    /// Where the value of `id` came from, whichever tab it belongs to.
    pub fn provenance(&self, id: &str) -> Option<&Provenance> {
        self.rows.iter().find(|row| row.id == id).map(|row| &row.provenance)
    }

    /// Whether an editor or pick list is open.
    pub fn is_editing(&self) -> bool {
        matches!(self.mode, Mode::Pick { .. } | Mode::Edit { .. })
    }

    /// The inline error from a rejected edit, if there is one.
    pub fn error(&self) -> Option<&str> {
        match &self.mode {
            Mode::Edit { error, .. } => error.as_deref(),
            Mode::Browse | Mode::Search | Mode::Pick { .. } | Mode::Details { .. } => None,
        }
    }

    /// The choices the open pick list offers.
    pub fn choices(&self) -> Option<&[String]> {
        match &self.mode {
            Mode::Pick { choices, .. } => Some(choices),
            Mode::Browse | Mode::Search | Mode::Edit { .. } | Mode::Details { .. } => None,
        }
    }

    /// The chosen index of the open pick list.
    pub fn pick_index(&self) -> Option<usize> {
        match &self.mode {
            Mode::Pick { index, .. } => Some(*index),
            Mode::Browse | Mode::Search | Mode::Edit { .. } | Mode::Details { .. } => None,
        }
    }

    /// Whether the open pick list is the colour theme list.
    pub(super) fn is_theme_pick(&self) -> bool {
        matches!(self.mode, Mode::Pick { .. }) && self.selected().is_some_and(|row| row.id == THEME_ID)
    }

    /// Select a tab by name.
    pub fn select_tab(&mut self, name: &str) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| *tab == name) else {
            return false;
        };
        if self.tab != index || !self.query.is_empty() {
            self.tab = index;
            self.row = 0;
            self.mode = Mode::Browse;
            // Naming a tab asks for that tab's rows, so a filter in force is
            // dropped rather than left drawing another tab's matches.
            self.query.clear();
            self.rebuild_tab();
        }
        true
    }

    /// Select a row by id, switching tabs when the id lives on another one.
    pub fn select_id(&mut self, id: &str) -> bool {
        let Some(index) = self.rows.iter().position(|row| row.id == id) else {
            return false;
        };
        // The row may be hidden by a filter, and a caller naming it wants it
        // selected, so the filter goes first.
        if !self.query.is_empty() {
            self.clear_query();
        }
        let tab = self.rows[index].spec.ui.tab;
        if self.select_tab(tab) || self.tab_name() == Some(tab) {
            self.row = self
                .tab_rows
                .iter()
                .position(|candidate| *candidate == index)
                .unwrap_or(0);
            return true;
        }
        false
    }

    /// Translate one keystroke.
    ///
    /// Every key is consumed: the editor under the overlay must not receive a
    /// letter meant for a value or for the search line.
    pub fn on_key(&mut self, key: KeyEvent) -> Outcome {
        if let Mode::Details { top } = &self.mode {
            match key.code {
                KeyCode::Esc | KeyCode::F(1) => self.mode = Mode::Browse,
                KeyCode::Up => top.set(top.get().saturating_sub(1)),
                KeyCode::Down => top.set(top.get().saturating_add(1)),
                KeyCode::PageUp => top.set(top.get().saturating_sub(5)),
                KeyCode::PageDown => top.set(top.get().saturating_add(5)),
                KeyCode::Home => top.set(0),
                KeyCode::End => top.set(usize::MAX),
                _ => {}
            }
            return Outcome::Handled;
        }
        match key.code {
            KeyCode::Esc => return self.escape(),
            KeyCode::Enter => return self.confirm(),
            _ => {}
        }
        if matches!(self.mode, Mode::Search) {
            match key.code {
                KeyCode::Backspace => {
                    self.query.pop();
                    self.restart_search();
                }
                KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.query.push(character);
                    self.restart_search();
                }
                KeyCode::Up => {
                    self.step(-1);
                }
                KeyCode::Down => {
                    self.step(1);
                }
                _ => {}
            }
            return Outcome::Handled;
        }
        if let Mode::Edit { buffer, error } = &mut self.mode {
            match key.code {
                KeyCode::Backspace => {
                    buffer.pop();
                    *error = None;
                    return Outcome::Handled;
                }
                KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buffer.push(character);
                    *error = None;
                    return Outcome::Handled;
                }
                KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => {}
                _ => return Outcome::Handled,
            }
        }
        match key.code {
            KeyCode::F(1)
                if matches!(self.mode, Mode::Browse)
                    && (self.selected().is_some() || self.selected_daemon().is_some()) =>
            {
                self.mode = Mode::Details { top: Cell::new(0) };
            }
            KeyCode::Up => return self.step(-1),
            KeyCode::Down => return self.step(1),
            // `tab` moves forward through the header and `shift+tab` back,
            // which is the order the tabs are drawn in: the two arrow keys keep
            // the same meaning.
            KeyCode::Left | KeyCode::BackTab => return self.left(),
            KeyCode::Right | KeyCode::Tab => return self.right(),
            // `/` opens the search line, and only from the row list: an open
            // pick list keeps the key, so a query never throws away a choice.
            // No other printable key starts one, so a stray character on the
            // list does nothing instead of changing what the screen shows.
            KeyCode::Char('/')
                if !key.modifiers.contains(KeyModifiers::CONTROL) && matches!(self.mode, Mode::Browse) =>
            {
                self.mode = Mode::Search;
            }
            // Both daemon-owned tabs can ask for a fresh report; a filter
            // stays in control until it is cleared.
            KeyCode::Char('r')
                if (self.on_daemon_tab() || self.tab_name() == Some(settings::registry::MEMORY_TAB))
                    && self.query.is_empty()
                    && matches!(self.mode, Mode::Browse)
                    && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                return Outcome::Reload;
            }
            _ => {}
        }
        Outcome::Handled
    }

    /// Leave the open widget, then the filter, and only then close the screen.
    ///
    /// A value being edited is abandoned first, so an `esc` that changes the
    /// screen never throws away what the row still shows. A filter is cleared
    /// next: closing the screen is the last thing `esc` does, which keeps a
    /// half-typed query from taking the screen with it.
    fn escape(&mut self) -> Outcome {
        match self.mode {
            Mode::Pick { .. } => {
                let theme_pick = self.selected().is_some_and(|row| row.id == THEME_ID);
                self.mode = Mode::Browse;
                if theme_pick {
                    Outcome::PreviewCancel
                } else {
                    Outcome::Handled
                }
            }
            Mode::Edit { .. } | Mode::Details { .. } => {
                self.mode = Mode::Browse;
                Outcome::Handled
            }
            Mode::Search => {
                self.mode = Mode::Browse;
                self.clear_query();
                Outcome::Handled
            }
            Mode::Browse => {
                if self.query.is_empty() {
                    return Outcome::Closed;
                }
                self.clear_query();
                Outcome::Handled
            }
        }
    }

    /// Left: move inside a pick list, otherwise to the previous tab.
    fn left(&mut self) -> Outcome {
        if let Some(outcome) = self.pick_step(-1) {
            return outcome;
        }
        if matches!(self.mode, Mode::Browse) {
            self.switch_tab(-1);
        }
        Outcome::Handled
    }

    /// Right: move inside a pick list, otherwise to the next tab.
    fn right(&mut self) -> Outcome {
        if let Some(outcome) = self.pick_step(1) {
            return outcome;
        }
        if matches!(self.mode, Mode::Browse) {
            self.switch_tab(1);
        }
        Outcome::Handled
    }

    /// Move the open pick list's selection; `None` when no list is open.
    fn pick_step(&mut self, delta: i32) -> Option<Outcome> {
        let theme_pick = self.is_theme_pick();
        let (before, after) = match &mut self.mode {
            Mode::Pick { choices, index } => {
                let last = choices.len().saturating_sub(1);
                let before = *index;
                *index = if delta < 0 {
                    index.saturating_sub(delta.unsigned_abs() as usize)
                } else {
                    (*index + delta as usize).min(last)
                };
                (before, *index)
            }
            _ => return None,
        };
        if theme_pick && after != before {
            Some(self.preview_outcome())
        } else {
            Some(Outcome::Handled)
        }
    }

    /// The preview outcome for the highlighted pick-list choice, when the
    /// selected row is the colour theme.
    fn preview_outcome(&self) -> Outcome {
        let Mode::Pick { choices, index } = &self.mode else {
            return Outcome::Handled;
        };
        match choices.get(*index) {
            Some(choice) if self.is_theme_pick() => Outcome::Preview(SettingChange {
                id: THEME_ID,
                value: SettingValue::Str(choice.clone()),
            }),
            _ => Outcome::Handled,
        }
    }

    /// Move the selection within the rows or the open pick list.
    ///
    /// The daemon tab has no registry row, so its selection is the daemon
    /// report's: moving it here keeps the two from sharing an index that means
    /// different things on different tabs.
    fn step(&mut self, delta: i32) -> Outcome {
        if self.on_daemon_tab() && self.query.is_empty() && matches!(self.mode, Mode::Browse) {
            let length = self.daemon.rows().len();
            self.daemon_row = stepped(self.daemon_row, length, delta);
            return Outcome::Handled;
        }
        let theme_pick = self.is_theme_pick();
        let (before, after) = match &mut self.mode {
            Mode::Browse | Mode::Search => {
                let before = self.row;
                self.row = stepped(before, self.tab_rows.len(), delta);
                (before, self.row)
            }
            Mode::Pick { choices, index } => {
                let before = *index;
                *index = stepped(before, choices.len(), delta);
                (before, *index)
            }
            Mode::Edit { .. } | Mode::Details { .. } => return Outcome::Handled,
        };
        self.follow_selection();
        if theme_pick && after != before {
            return self.preview_outcome();
        }
        Outcome::Handled
    }

    /// Move to the previous or next tab, wrapping around.
    ///
    /// A filter already decides which rows are on screen and which tab the
    /// header names, so the tab keys do nothing until it is cleared.
    fn switch_tab(&mut self, delta: i32) {
        if self.tabs.is_empty() || !self.query.is_empty() {
            return;
        }
        let count = self.tabs.len();
        self.tab = if delta < 0 {
            (self.tab + count - 1) % count
        } else {
            (self.tab + 1) % count
        };
        self.row = 0;
        self.mode = Mode::Browse;
        self.rebuild_tab();
    }

    /// A new query reads from the top of its own result.
    fn restart_search(&mut self) {
        self.row = 0;
        self.rebuild_tab();
    }

    /// Drop the filter and show the selected tab's rows again.
    fn clear_query(&mut self) {
        if self.query.is_empty() {
            return;
        }
        self.query.clear();
        self.row = 0;
        self.rebuild_tab();
    }

    /// Rebuild the visible row indices: the selected tab's, or every match
    /// while a query is in force.
    ///
    /// The daemon tab holds no registry row: its length is the server's report,
    /// so the selection is clamped to that instead and every registry row is
    /// hidden while it is open. A query outranks it, because the filter
    /// searches the registry's rows and none of the daemon's.
    fn rebuild_tab(&mut self) {
        let pinned = matches!(self.mode, Mode::Pick { .. } | Mode::Edit { .. } | Mode::Details { .. })
            .then(|| self.selected().map(|row| row.id))
            .flatten();

        if self.on_daemon_tab() && self.query.is_empty() {
            self.tab_rows.clear();
            self.row = 0;
            self.daemon_row = match self.daemon.rows().len() {
                0 => 0,
                length => self.daemon_row.min(length - 1),
            };
            return;
        }
        self.tab_rows.clear();
        if self.query.is_empty() {
            let tab = self.tab_name();
            self.tab_rows.extend(
                self.rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| Some(row.spec.ui.tab) == tab)
                    .map(|(index, _)| index),
            );
        } else {
            // Best hit first, so the selection a query lands on is the row it
            // describes best rather than the first one that happens to share
            // its letters. Equal scores keep registry order, which is why a
            // one-letter query still reads top to bottom.
            let needle = self.query.to_lowercase();
            let mut ranked: Vec<(i32, usize)> = Vec::with_capacity(self.rows.len());
            for (index, row) in self.rows.iter().enumerate() {
                if let Some(score) = match_score(&needle, row, self.lang) {
                    ranked.push((score, index));
                }
            }
            ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            self.tab_rows.extend(ranked.into_iter().map(|(_, index)| index));
        }
        self.row = match self.tab_rows.len() {
            0 => 0,
            length => self.row.min(length - 1),
        };
        if let Some(id) = pinned {
            if let Some(position) = self.tab_rows.iter().position(|&index| self.rows[index].id == id) {
                self.row = position;
            } else {
                self.mode = Mode::Browse;
            }
        }
        self.follow_selection();
    }

    /// Name the tab the selected match lives on, so the header says where the
    /// row a filter landed on came from.
    fn follow_selection(&mut self) {
        if self.query.is_empty() {
            return;
        }
        let Some(tab) = self.selected().map(|row| row.spec.ui.tab) else {
            return;
        };
        if let Some(index) = self.tabs.iter().position(|candidate| *candidate == tab) {
            self.tab = index;
        }
    }

    /// Act on the selected row: open its widget, or settle it.
    ///
    /// Nothing on the daemon tab opens a widget, because the client cannot
    /// write a daemon value: `Enter` there is read as "nothing to do" rather
    /// than reported as a failure.
    fn confirm(&mut self) -> Outcome {
        // Enter in the search line hands the keys back to the rows without
        // touching the setting the filter landed on: a search types a query,
        // it does not change a value.
        if matches!(self.mode, Mode::Search) {
            self.mode = Mode::Browse;
            return Outcome::Handled;
        }
        if self.on_daemon_tab() && self.query.is_empty() {
            return Outcome::Handled;
        }
        let Some((id, spec, current, text)) = self
            .selected()
            .map(|row| (row.id, row.spec, row.value.clone(), row.text()))
        else {
            return Outcome::Handled;
        };
        let tune = horon_agent_sdk::MEMORY_SETTINGS
            .iter()
            .find(|setting| setting.key == id);
        if tune.is_some()
            && (!self.daemon.rows().iter().any(|row| row.key == "mnemopi.recall_limit")
                || !self.daemon.rows().iter().any(|row| row.key == id))
        {
            // interval and autolearn were also reported by read-only daemons.
            // The first writable schema always includes this new-only key.
            self.notice(
                crate::i18n::session(self.lang, crate::i18n::SessionKey::SettingsDaemonMemoryUnsupported).into(),
            );
            return Outcome::Handled;
        }
        if tune.is_some() && !spec.accepts(&current) {
            self.notice(crate::i18n::session(self.lang, crate::i18n::SessionKey::SettingsDaemonInvalidValue).into());
            return Outcome::Handled;
        }
        match self.mode.clone() {
            Mode::Browse => match spec.kind {
                SettingKind::Bool if tune.is_some() => {
                    let choices = vec!["false".to_string(), "true".to_string()];
                    self.mode = Mode::Pick {
                        index: usize::from(current == SettingValue::Bool(true)),
                        choices,
                    };
                    Outcome::Handled
                }
                SettingKind::Bool => {
                    let value = SettingValue::Bool(!matches!(current, SettingValue::Bool(true)));
                    self.settle(id, spec, value)
                }
                SettingKind::Enum(values) => {
                    let choices: Vec<String> = values.iter().map(|value| (*value).to_string()).collect();
                    self.mode = Mode::Pick {
                        index: choice_index(&choices, &current),
                        choices,
                    };
                    Outcome::Handled
                }
                SettingKind::Text if id == THEME_ID => {
                    let choices = self.theme_choices.clone();
                    let index = choice_index(&choices, &current);
                    self.mode = Mode::Pick { index, choices };
                    Outcome::Handled
                }
                SettingKind::Text | SettingKind::Number | SettingKind::Array => {
                    self.mode = Mode::Edit {
                        buffer: if id == "timezone" { raw_text(&current) } else { text },
                        error: None,
                    };
                    Outcome::Handled
                }
            },
            Mode::Pick { choices, index } => match choices.get(index).cloned() {
                Some(choice) if spec.kind == SettingKind::Bool => {
                    self.settle(id, spec, SettingValue::Bool(choice == "true"))
                }
                Some(choice) => self.settle(id, spec, SettingValue::Str(choice)),
                None => {
                    self.mode = Mode::Browse;
                    Outcome::Handled
                }
            },
            Mode::Edit { buffer, .. } => {
                if id == "timezone" {
                    return match crate::timezone::parse_setting_input(&buffer) {
                        Ok(parsed) => self.settle(id, spec, SettingValue::Str(parsed.as_str().to_string())),
                        Err(err) => {
                            self.mode = Mode::Edit {
                                buffer,
                                error: Some(err.to_string()),
                            };
                            Outcome::Handled
                        }
                    };
                }
                match edit_value(spec, &buffer) {
                    Some(value) => self.settle(id, spec, value),
                    None => {
                        self.mode = Mode::Edit {
                            buffer,
                            error: Some(edit_error(spec)),
                        };
                        Outcome::Handled
                    }
                }
            }
            // Handled above, before a row is read at all.
            Mode::Search | Mode::Details { .. } => Outcome::Handled,
        }
    }

    /// Close the widget and report a value, once the declaration accepts it.
    fn settle(&mut self, id: &'static str, spec: &'static SettingSpec, value: SettingValue) -> Outcome {
        if !spec.accepts(&value) {
            self.mode = Mode::Edit {
                buffer: raw_text(&value),
                error: Some(format!("{} needs {}", spec.ui.label, spec.kind.label())),
            };
            return Outcome::Handled;
        }
        if settings::registry::daemon_editable(id).is_some() && self.selected().is_some_and(|row| row.value == value) {
            self.mode = Mode::Browse;
            return Outcome::Handled;
        }
        if let Some(setting) = horon_agent_sdk::MEMORY_SETTINGS
            .iter()
            .find(|setting| setting.key == id)
            && let Err(error) = setting.validate(&raw_text(&value))
        {
            self.mode = Mode::Edit {
                buffer: raw_text(&value),
                error: Some(error.to_string()),
            };
            return Outcome::Handled;
        }
        self.mode = Mode::Browse;
        let change = SettingChange { id, value };
        if settings::registry::daemon_editable(id).is_some() {
            Outcome::DaemonChange(change)
        } else {
            Outcome::Change(change)
        }
    }
}

/// One daemon-owned row, valued from the last report.
fn daemon_row(daemon: &DaemonSettings, spec: &'static SettingSpec) -> Row {
    let (value, provenance) = daemon_value(daemon, spec);
    Row {
        id: spec.id,
        spec,
        value,
        provenance,
    }
}

/// The reported value of a daemon-owned key, or the state that says none arrived.
fn daemon_value(daemon: &DaemonSettings, spec: &SettingSpec) -> (SettingValue, Provenance) {
    match daemon.rows().iter().find(|row| row.key == spec.id) {
        Some(row) => {
            let value = match spec.kind {
                SettingKind::Bool => row.value.parse().map(SettingValue::Bool).map_err(|_| ()),
                SettingKind::Number => row.value.parse().map(SettingValue::Number).map_err(|_| ()),
                _ => return (SettingValue::Str(row.value.clone()), Provenance::Daemon),
            };
            match value {
                Ok(value) => (value, Provenance::Daemon),
                Err(()) => (SettingValue::Str("(invalid daemon value)".into()), Provenance::Daemon),
            }
        }
        // A daemon older than the request cannot name a value; the row says so
        // rather than presenting one backend as the one in force.
        None => (SettingValue::Str("(not reported)".to_string()), Provenance::Daemon),
    }
}

/// One step within a list of `length` rows, clamped at both ends.
fn stepped(position: usize, length: usize, delta: i32) -> usize {
    if length == 0 {
        return 0;
    }
    let last = length - 1;
    if delta < 0 {
        position.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        (position + delta as usize).min(last)
    }
}

/// How well a lowercased query matches this row, or nothing when it does not.
///
/// A row is searched by label, key, description and registry metadata, each as
/// a case-insensitive substring: the three fields spell out what a reader would
/// type, so `wheel` finds `Wheel scrolls`, `context` finds
/// `statusline.context_window`, and a word only a key or a description carries
/// finds its row on a tab that is not open. The best field decides the rank, so
/// the row a query lands on is the one whose name it matches before the ones it
/// only shares a key or a sentence with.
fn contains_case_insensitive(haystack: &str, lower_needle: &str) -> bool {
    if lower_needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && lower_needle.is_ascii() {
        let needle = lower_needle.as_bytes();
        return haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    haystack.to_lowercase().contains(lower_needle)
}

fn match_score(needle: &str, row: &Row, lang: Language) -> Option<i32> {
    let localized_label = i18n::setting_label(lang, row.id, row.spec.ui.label);
    let localized_desc = i18n::setting_description(lang, row.id, row.spec.ui.description);
    if contains_case_insensitive(row.spec.ui.label, needle) || contains_case_insensitive(localized_label, needle) {
        Some(3)
    } else if contains_case_insensitive(row.id, needle) {
        Some(2)
    } else if contains_case_insensitive(row.spec.ui.description, needle)
        || contains_case_insensitive(localized_desc, needle)
    {
        Some(1)
    } else if contains_case_insensitive(row.spec.env, needle)
        || contains_case_insensitive(row.spec.ui.tab, needle)
        || contains_case_insensitive(row.spec.ui.group, needle)
        || contains_case_insensitive(i18n::settings_tab(lang, row.spec.ui.tab), needle)
        || contains_case_insensitive(i18n::settings_group(lang, row.spec.ui.group), needle)
        || matches!(row.spec.kind, SettingKind::Enum(choices)
            if choices.iter().any(|choice| contains_case_insensitive(choice, needle)))
    {
        Some(0)
    } else {
        None
    }
}

/// The tabs in registry order, each named once, then the daemon tab.
///
/// The daemon tab is last and is not a registry tab: its rows come from the
/// server, so nothing in the registry can add or remove it.
fn tab_names() -> Vec<&'static str> {
    let mut tabs: Vec<&'static str> = Vec::new();
    for spec in settings::registry::REGISTRY {
        if !tabs.contains(&spec.ui.tab) {
            tabs.push(spec.ui.tab);
        }
    }
    // The daemon-owned tab sits beside the read-only daemon report it is checked
    // against, and before it so the editable rows stay left of the table.
    if !settings::registry::DAEMON_EDITABLE.is_empty() && !tabs.contains(&settings::registry::MEMORY_TAB) {
        tabs.push(settings::registry::MEMORY_TAB);
    }
    tabs.push(DAEMON_TAB);
    tabs
}

/// The position of the current value inside a choice list.
fn choice_index(choices: &[String], value: &SettingValue) -> usize {
    match value {
        SettingValue::Str(current) => choices.iter().position(|choice| choice == current).unwrap_or(0),
        SettingValue::Bool(_) | SettingValue::Number(_) | SettingValue::List(_) => 0,
    }
}

/// How a value is written when it is not being edited.
fn raw_text(value: &SettingValue) -> String {
    match value {
        SettingValue::Bool(value) => value.to_string(),
        SettingValue::Str(value) => value.clone(),
        SettingValue::Number(value) => value.to_string(),
        SettingValue::List(items) => items.join(", "),
    }
}

/// Turn an editor line back into the value its declaration promises, or nothing
/// when the text is not that kind or names a number out of its range.
fn edit_value(spec: &SettingSpec, buffer: &str) -> Option<SettingValue> {
    match spec.kind {
        SettingKind::Bool | SettingKind::Enum(_) => None,
        SettingKind::Text => Some(SettingValue::Str(buffer.to_string())),
        SettingKind::Number => match buffer.trim().parse::<i64>() {
            Ok(number) if spec.range().is_none_or(|range| range.contains(&number)) => {
                Some(SettingValue::Number(number))
            }
            Ok(_) | Err(_) => None,
        },
        SettingKind::Array => Some(SettingValue::List(
            buffer
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect(),
        )),
    }
}

/// What an editor says when its line is not the declared kind.
fn edit_error(spec: &SettingSpec) -> String {
    let label = spec.ui.label;
    if !matches!(spec.kind, SettingKind::Number) {
        return format!("{label} needs {}", spec.kind.label());
    }
    match spec.range().map(|range| (*range.start(), *range.end())) {
        None => format!("{label} needs a whole number"),
        Some((min, i64::MAX)) => format!("{label} needs a whole number, {min} or more"),
        Some((min, max)) => format!("{label} needs a whole number from {min} to {max}"),
    }
}

/// The theme names the pick list offers: the built-in themes, then the user
/// files in `dir`, sorted.
fn theme_choices(dir: &std::path::Path) -> Vec<String> {
    let builtins = crate::theme::builtin_names();
    let mut choices: Vec<String> = builtins.iter().map(|name| (*name).to_string()).collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return choices;
    };
    let mut user: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !builtins.contains(&stem) && !user.iter().any(|existing| existing == stem) {
            user.push(stem.to_string());
        }
    }
    user.sort();
    choices.append(&mut user);
    choices
}
