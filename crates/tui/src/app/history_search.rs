//! The history search: the drafts sent before this one, offered as a list.
//!
//! `up` walks the drafts one at a time, which stops working once the one the
//! user wants is a hundred lines back. The list is the same picker the model and
//! session commands use, so its filter and its keys are already known, and it
//! reports a row by the row's place in the walk rather than by its text: the
//! same message can be sent twice, and a multi-line draft is one entry.
//!
//! A chosen draft goes back into the editor and is not sent. A draft is normally
//! recalled to be changed, and sending it on the key that fills it would leave
//! the user with nothing to edit.

use super::App;
use crate::overlays::picker::{Kind, Picker, Row};

impl App {
    /// Open the list of drafts sent before this one, newest first.
    ///
    /// The drafts are the client's own, so the list is complete the moment it
    /// opens: nothing is asked of the harness and the list never loads.
    pub(crate) fn open_history_search(&mut self) {
        let rows: Vec<Row> = self
            .history
            .drafts()
            .enumerate()
            .map(|(position, draft)| draft_row(position, draft, &self.symbols, self.language))
            .collect();
        let title = crate::i18n::ui(self.language, crate::i18n::UiKey::PickerTitleHistory);
        let empty = crate::i18n::screen(self.language, crate::i18n::ScreenKey::PickerEmptyHistory);
        self.picker = Some(Picker::new(Kind::History, title, rows, empty).with_language(self.language));
    }

    /// Put the draft a chosen row names back in the editor.
    ///
    /// The walk ends here: the draft on screen is no longer the one the walk
    /// stood on, so a later `down` must not replace the recalled text with the
    /// draft the walk was going to return to. A value the history no longer
    /// holds is ignored rather than put back as some other draft.
    pub(crate) fn recall_draft(&mut self, value: &str) {
        let Ok(position) = value.parse::<usize>() else {
            return;
        };
        let Some(draft) = self.history.draft_at(position) else {
            return;
        };
        let draft = draft.to_string();
        self.history.reset();
        self.input.set_text(&draft);
    }
}

/// One row for a draft: the first line names it, the line count follows when it
/// has more than one, every subsequent line (and the joined text) is searchable
/// by the picker filter, and the whole draft is what the preview shows.
fn draft_row(
    position: usize,
    draft: &str,
    symbols: &crate::theme::Symbols,
    language: horon_agent_tool_types::Language,
) -> Row {
    // An attachment reads as its chip, as the editor draws it.
    let draft = crate::anchor::labels_in(draft, symbols);
    // Split the way the editor counts lines, so a draft that ends with a
    // newline still says it has the empty line after it.
    let lines: Vec<&str> = draft.split('\n').collect();
    let label = lines.first().copied().unwrap_or("").to_string();
    let preview = lines.iter().map(|line| line.to_string()).collect();
    let mut row = Row::new(label, position.to_string()).with_preview(preview);
    if lines.len() > 1 {
        let mut search: Vec<String> = lines[1..].iter().map(|line| (*line).to_string()).collect();
        search.push(lines.join(" "));
        row = row
            .with_detail(format_line_count(language, lines.len()))
            .with_search(search);
    }
    row
}

fn format_line_count(language: horon_agent_tool_types::Language, count: usize) -> String {
    use horon_agent_tool_types::Language as L;
    match language {
        L::En => format!("{count} lines"),
        L::Ko => format!("{count}줄"),
        L::Jp => format!("{count}行"),
        L::Zh => format!("{count} 行"),
        L::Es => format!("{count} líneas"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use horon_agent_tool_types::Language;

    #[test]
    fn ctrl_r_history_search_matches_korean_multiline_body_and_localizes_line_count() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new("test socket".to_string(), rx);
        app.language = Language::Ko;
        app.history.record("첫번째 단일 줄 초안");
        app.history.record("배포 체크리스트\n스테이징 검증 완료\n카나리 롤아웃");

        app.open_history_search();
        let picker = app.picker.as_mut().expect("history picker open");
        // Multi-line Korean draft carries localized line count detail.
        assert_eq!(picker.selected_row().expect("newest row").detail, "3줄");

        // Typing a Korean word from line 2 ("스테이징") must match the multi-line draft.
        for ch in "스테이징".chars() {
            picker.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(picker.visible().len(), 1);
        let selected = picker.selected_row().expect("matched row").value.clone();
        app.recall_draft(&selected);
        assert_eq!(app.input.text(), "배포 체크리스트\n스테이징 검증 완료\n카나리 롤아웃");
    }
}
