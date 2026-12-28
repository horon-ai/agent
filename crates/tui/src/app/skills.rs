//! `/skills` and the rows it offers: the list the harness reports, the draft a
//! chosen row puts in the editor, and the names the slash popup offers.
//!
//! The list belongs to the session. A switch or a new session clears it, and
//! the bridge sends the new session's list right after the attach, so a name
//! the client left behind is never offered for the session now on screen.
//!
//! A chosen row is a draft, not a send: the invocation is the part the client
//! knows, and the request after it is the user's to write. It goes through the
//! ordinary submit path, so it queues during a turn exactly as typed text does.

use super::{Action, App};
use crate::commands::Skill;
use crate::overlays::picker::{Kind, Picker, Row};
use crate::sdk_bridge::SkillRow;

impl App {
    /// `/skills`: the list as last reported, refreshed when the answer comes.
    ///
    /// The rows already known are shown at once rather than behind a loading
    /// line: the list changes only when the harness reports a different set,
    /// and waiting for a round trip would hide names the client already has.
    pub(crate) fn open_skills(&mut self) -> Option<Action> {
        let rows = self.skill_rows();
        let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleSkills);
        let empty = crate::i18n::screen(self.language, crate::i18n::ScreenKey::PickerEmptySkills);
        self.picker = Some(
            if rows.is_empty() {
                Picker::loading(Kind::Skills, title, empty)
            } else {
                Picker::new(Kind::Skills, title, rows, empty)
            }
            .with_language(self.language),
        );
        Some(Action::Skills)
    }

    /// The harness's answer: it replaces the list, and the open list with it.
    ///
    /// The replacement is whole, because the answer names one session's skills.
    /// A list the client is not showing is filled too: `fill` keeps rows for
    /// the list that asked for them and drops the rest.
    ///
    /// A file with a mistake in it is named only to a user who asked for the
    /// list: the client reads it for itself after every attach.
    pub fn show_skills(&mut self, rows: Vec<SkillRow>, unusable: &[(String, String)]) {
        if self.picker.as_ref().is_some_and(|picker| picker.kind() == Kind::Skills) {
            for (path, reason) in unusable {
                let text = crate::i18n::screen(self.language, crate::i18n::ScreenKey::SkillUnusable);
                self.transcript
                    .push_warning(text.replace("{path}", path).replace("{reason}", reason));
            }
        }
        self.commands.set_skills(rows.iter().map(skill_entry).collect());
        self.skills = rows;
        let rows = self.skill_rows();
        self.fill(Kind::Skills, rows);
    }

    /// Put a chosen skill's invocation in the editor, unsent.
    ///
    /// The trailing space is where the request starts: the invocation alone is
    /// a complete line, and every character typed after it lands in the words
    /// the skill is asked to follow.
    pub(crate) fn draft_skill(&mut self, name: &str) {
        self.history.reset();
        self.input.set_text(&format!("/skill:{name} "));
    }

    /// The rows the list draws, in the order the harness reported them.
    fn skill_rows(&self) -> Vec<Row> {
        self.skills.iter().map(skill_row).collect()
    }
}

/// One row of the list: the name, the harness's line about it, and the preview.
fn skill_row(skill: &SkillRow) -> Row {
    // The name is the label and the value; the description is the second
    // column. Neither the path nor the tool list is searchable: a filter on
    // either would keep every skill read from the same directory.
    let label = crate::overlays::picker_draw::sanitize_picker_line(&skill.name);
    let detail = skill
        .description
        .lines()
        .next()
        .map_or_else(String::new, crate::overlays::picker_draw::sanitize_picker_line);
    Row::new(label, skill.name.clone())
        .with_detail(detail)
        .with_preview(skill_preview(skill))
}

/// The lines the preview pane shows while this row is selected.
///
/// The last line is the one the user needs before pressing enter: what the key
/// does with the row, which no other list says because no other list fills the
/// editor rather than acting.
fn skill_preview(skill: &SkillRow) -> Vec<String> {
    let mut lines = Vec::with_capacity(4);
    for desc_line in skill
        .description
        .lines()
        .map(crate::overlays::picker_draw::sanitize_picker_line)
        .filter(|line| !line.is_empty())
    {
        lines.push(desc_line);
    }
    if let Some(path) = &skill.path {
        lines.push(format!(
            "path: {}",
            crate::overlays::picker_draw::sanitize_picker_line(path)
        ));
    }
    if !skill.allowed_tools.is_empty() {
        let tools: Vec<String> = skill
            .allowed_tools
            .iter()
            .map(|tool| crate::overlays::picker_draw::sanitize_picker_line(tool))
            .collect();
        lines.push(format!("allowed tools: {}", tools.join(", ")));
    }
    lines.push(format!(
        "enter puts /skill:{} in the draft",
        crate::overlays::picker_draw::sanitize_picker_line(&skill.name)
    ));
    lines
}

/// The command-list view of one row, for the resolver and `/help`.
fn skill_entry(skill: &SkillRow) -> Skill {
    Skill {
        name: skill.name.clone(),
        description: skill.description.clone(),
    }
}
