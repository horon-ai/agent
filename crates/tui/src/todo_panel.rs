use std::borrow::Cow;

use horon_agent_sdk::todo::TodoItem;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::i18n::{self, UiKey};
use crate::look;
use crate::theme::{Symbols, Theme};

/// The most items the panel draws under its heading.
const MAX_ITEMS: usize = 8;
/// Cells of the progress bar in the heading.
const BAR_CELLS: usize = 12;
/// Columns a row keeps before its glyph.
const ROW_INDENT: &str = "  ";

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TodoPanel {
    total: usize,
    completed: usize,
    rows: Vec<TodoRow>,
    /// The complete list the rows summarize, in stored order.
    ///
    /// Kept beside the rows so the editor and the passive display are built
    /// from the same read: an edit refreshes both, and neither can show rows
    /// from a revision the other does not hold.
    items: Vec<TodoItem>,
    /// The stored list's revision, absent on a harness that does not report
    /// one. Without it an edit cannot be checked, so the list stays read-only.
    revision: Option<String>,
    /// The status change sent and not yet answered, if any.
    ///
    /// One at a time: a second edit sent before the first answer would carry a
    /// revision that the first is about to replace.
    pending: Option<TodoPending>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TodoPending {
    pub id: String,
    pub status: String,
}

/// One revision-checked status change the todo view asks the bridge to commit.
///
/// It is a named value rather than a four-field variant so the action stays one
/// line in the app's vocabulary and the fields are documented where the todo
/// state lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoStatusRequest {
    pub session_id: String,
    pub revision: String,
    pub id: String,
    pub status: String,
}

#[derive(Debug, PartialEq, Eq)]
struct TodoRow {
    /// The item's stored status: `pending`, `in_progress`, `blocked`,
    /// `completed` or `cancelled`.
    status: String,
    text: String,
}

impl TodoPanel {
    pub(crate) fn from_snapshot(items: &[TodoItem], revision: Option<String>) -> Self {
        let mut panel = Self {
            items: items.to_vec(),
            revision,
            ..Self::default()
        };
        for item in items {
            if item.status != "cancelled" {
                panel.total += 1;
                if item.status == "completed" {
                    panel.completed += 1;
                }
            }
        }
        if panel.completed == panel.total {
            // Keep the snapshot and revision for /todo, even with no live panel.
            return panel;
        }
        // The whole list in stored order, so the reader sees the plan as it was
        // written with finished steps struck through. A list longer than the
        // panel gives up its oldest finished rows first: the open work is what
        // the panel is for.
        let excess = items.len().saturating_sub(MAX_ITEMS);
        let mut drop_finished = excess;
        let mut rows: Vec<TodoRow> = Vec::with_capacity(items.len().min(MAX_ITEMS));
        for item in items {
            let finished = matches!(item.status.as_str(), "completed" | "cancelled");
            if finished && drop_finished > 0 {
                drop_finished -= 1;
                continue;
            }
            if rows.len() >= MAX_ITEMS {
                break;
            }
            let mut text = String::new();
            if let Some(group) = item.group.as_deref().filter(|group| !group.trim().is_empty()) {
                append_text(&mut text, group);
                text.push_str(" / ");
            }
            append_text(&mut text, &item.content);
            if item.status == "blocked"
                && let Some(reason) = item.blocker.as_deref().filter(|reason| !reason.trim().is_empty())
            {
                text.push_str(" · ");
                append_text(&mut text, reason);
            }
            rows.push(TodoRow {
                status: item.status.clone(),
                text,
            });
        }
        panel.rows = rows;
        panel
    }

    /// Share of the list that is done, or none when there is nothing to count.
    ///
    /// A cancelled item is not in `total`, so the share describes the work that
    /// is still expected; an empty list has no share at all, which is what makes
    /// a progress report from it indeterminate rather than 0%.
    pub(crate) fn percent(&self) -> Option<u8> {
        if self.total == 0 {
            return None;
        }
        Some((self.completed * 100 / self.total) as u8)
    }

    pub(crate) fn height(&self, available: u16) -> u16 {
        if self.rows.is_empty() || available < 2 {
            return 0;
        }
        (self.rows.len() as u16 + 1).min(available)
    }

    /// The panel's rows, with the header's counts one gap after its bar.
    ///
    /// The width-aware form, [`Self::lines_sized`], right-aligns the counts and
    /// cuts long rows; this one keeps the frozen call shape of the layout.
    pub(crate) fn lines_in<'a>(
        &'a self,
        height: u16,
        theme: &'a Theme,
        symbols: Symbols,
        spin: &'static str,
        lang: horon_agent_tool_types::Language,
    ) -> impl Iterator<Item = Line<'a>> {
        self.build(height, None, theme, symbols, spin, lang)
    }

    /// The panel's rows for a pane `width` columns wide: the counts sit against
    /// the right edge and a row longer than the pane ends in the ellipsis.
    pub(crate) fn lines_sized<'a>(
        &'a self,
        height: u16,
        width: u16,
        theme: &'a Theme,
        symbols: Symbols,
        spin: &'static str,
        lang: horon_agent_tool_types::Language,
    ) -> impl Iterator<Item = Line<'a>> {
        self.build(height, Some(usize::from(width)), theme, symbols, spin, lang)
    }

    fn build<'a>(
        &'a self,
        height: u16,
        width: Option<usize>,
        theme: &'a Theme,
        symbols: Symbols,
        spin: &'static str,
        lang: horon_agent_tool_types::Language,
    ) -> impl Iterator<Item = Line<'a>> {
        let shown = usize::from(height.saturating_sub(1));
        // A panel shorter than the list gives up its finished rows first, in
        // stored order, so the open work stays on screen.
        let mut drop_finished = self.rows.len().saturating_sub(shown);
        let mut kept: Vec<&TodoRow> = Vec::with_capacity(self.rows.len().min(shown));
        for row in &self.rows {
            if matches!(row.status.as_str(), "completed" | "cancelled") && drop_finished > 0 {
                drop_finished -= 1;
                continue;
            }
            if kept.len() >= shown {
                break;
            }
            kept.push(row);
        }
        let hidden = self.items.len().saturating_sub(kept.len());
        let muted = Style::default().fg(theme.core.muted);
        let mut left = Vec::with_capacity(4);
        left.push(Span::styled(
            i18n::ui(lang, UiKey::TodosHeading),
            Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD),
        ));
        left.push(Span::raw("  "));
        left.extend(look::progress_bar(
            self.completed,
            self.total,
            BAR_CELLS,
            &symbols,
            Style::default().fg(theme.core.accent),
            Style::default().fg(theme.surface.dim),
        ));
        let mut counts = format!(
            "{}/{} {}",
            self.completed,
            self.total,
            i18n::ui(lang, UiKey::TodosComplete)
        );
        if hidden > 0 {
            counts.push_str(&format!(
                " {} {hidden} {}",
                symbols.separator,
                i18n::ui(lang, UiKey::TodosMore)
            ));
        }
        let heading = match width {
            Some(width) => look::split_row(
                left,
                vec![Span::styled(counts, muted)],
                width,
                Style::default(),
                symbols.ellipsis,
            ),
            None => {
                left.push(Span::raw("  "));
                left.push(Span::styled(counts, muted));
                Line::from(left)
            }
        };
        let heading = (height > 0 && !self.rows.is_empty()).then_some(heading);
        heading.into_iter().chain(kept.into_iter().map(move |row| {
            let text = Style::default().fg(theme.core.text);
            let struck = muted.add_modifier(Modifier::CROSSED_OUT);
            let (glyph, glyph_style, text_style) = match row.status.as_str() {
                "completed" => (symbols.tool_done, Style::default().fg(theme.core.success), struck),
                "cancelled" => (symbols.todo_cancelled, muted, struck),
                "in_progress" => (
                    spin,
                    Style::default().fg(theme.core.accent),
                    text.add_modifier(Modifier::BOLD),
                ),
                "blocked" => (symbols.todo_blocked, Style::default().fg(theme.core.warning), text),
                _ => (symbols.todo_pending, muted, text),
            };
            let lead = format!("{ROW_INDENT}{glyph} ");
            let body: Cow<'a, str> = match width {
                Some(width) => look::truncate_text(
                    &row.text,
                    width.saturating_sub(look::spans_width(&[Span::raw(lead.as_str())])),
                    symbols.ellipsis,
                ),
                None => Cow::Borrowed(row.text.as_str()),
            };
            Line::from(vec![Span::styled(lead, glyph_style), Span::styled(body, text_style)])
        }))
    }

    /// The complete list the rows summarize, in stored order.
    pub(crate) fn items(&self) -> &[TodoItem] {
        &self.items
    }

    /// The revision of the stored list these items were read from.
    pub(crate) fn revision(&self) -> Option<&str> {
        self.revision.as_deref()
    }

    /// The status change already sent and not yet answered.
    pub(crate) fn pending(&self) -> Option<&TodoPending> {
        self.pending.as_ref()
    }

    /// Remember one status change as in flight.
    ///
    /// Refused when another change is already in flight: both would carry the
    /// same expected revision, and the answer to the first would make the
    /// second stale after the user had already been told it was sent.
    pub(crate) fn begin_edit(&mut self, id: String, status: String) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(TodoPending { id, status });
        true
    }

    /// Forget the in-flight change; the answer (applied or refused) settled it.
    pub(crate) fn clear_edit(&mut self) {
        self.pending = None;
    }

    /// Put an in-flight change back after the panel was rebuilt from a fresh
    /// read.
    ///
    /// A `TodoChanged` refresh can arrive while the answer to an edit is still
    /// on its way. Dropping the pending marker there would let a second press
    /// carry the revision the first one is about to replace.
    pub(crate) fn restore_pending(&mut self, pending: Option<TodoPending>) {
        self.pending = pending;
    }
}

fn append_text(out: &mut String, value: &str) {
    out.extend(value.chars().take(512).map(|ch| if ch.is_control() { ' ' } else { ch }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;
    use horon_agent_tool_types::Language;

    fn item(status: &str, content: &str) -> TodoItem {
        TodoItem {
            content: content.to_string(),
            status: status.to_string(),
            id: content.to_string(),
            ..TodoItem::default()
        }
    }

    fn five_states() -> TodoPanel {
        TodoPanel::from_snapshot(
            &[
                item("completed", "wrote"),
                item("in_progress", "testing"),
                item("pending", "shipping"),
                item("cancelled", "dropped"),
                item("blocked", "waiting"),
            ],
            None,
        )
    }

    fn drawn(panel: &TodoPanel, height: u16, width: u16, preset: SymbolPreset) -> Vec<String> {
        let theme = Theme::default();
        let symbols = preset.symbols();
        panel
            .lines_sized(height, width, &theme, symbols, symbols.spinner[0], Language::En)
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn each_of_the_five_states_has_its_own_glyph_and_text_in_unicode_and_ascii() {
        let panel = five_states();
        let unicode = drawn(&panel, 6, 40, SymbolPreset::Unicode);
        assert_eq!(unicode[1].trim_end(), "  ✓ wrote");
        assert_eq!(unicode[2].trim_end(), "  ⠋ testing");
        assert_eq!(unicode[3].trim_end(), "  ○ shipping");
        assert_eq!(unicode[4].trim_end(), "  ⊘ dropped");
        assert_eq!(unicode[5].trim_end(), "  ▲ waiting");
        let ascii = drawn(&panel, 6, 40, SymbolPreset::Ascii);
        assert_eq!(ascii[1].trim_end(), "  + wrote");
        assert_eq!(ascii[2].trim_end(), "  - testing");
        assert_eq!(ascii[3].trim_end(), "  o shipping");
        assert_eq!(ascii[4].trim_end(), "  - dropped");
        assert_eq!(ascii[5].trim_end(), "  ! waiting");
    }

    #[test]
    fn the_header_keeps_its_exact_count_text_against_the_right_edge() {
        let rows = drawn(&five_states(), 6, 40, SymbolPreset::Unicode);
        assert_eq!(rows[0], format!("Todos  ━━━─────────{}1/4 complete", " ".repeat(9)));
        let narrow = drawn(&five_states(), 6, 20, SymbolPreset::Unicode);
        assert_eq!(narrow[0].trim_end(), "Todos  ━━━─────────");
    }

    #[test]
    fn a_panel_two_rows_tall_draws_the_header_and_the_open_work_first() {
        let rows = drawn(&five_states(), 2, 50, SymbolPreset::Unicode);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].ends_with("1/4 complete · 4 more"), "{rows:?}");
        assert_eq!(rows[1].trim_end(), "  ⠋ testing");
        let header_only = drawn(&five_states(), 1, 40, SymbolPreset::Unicode);
        assert_eq!(header_only.len(), 1);
    }

    #[test]
    fn a_list_longer_than_the_panel_says_how_many_items_it_leaves_out() {
        let items: Vec<TodoItem> = (0..11).map(|n| item("pending", &format!("step {n}"))).collect();
        let panel = TodoPanel::from_snapshot(&items, None);
        let rows = drawn(&panel, 9, 60, SymbolPreset::Unicode);
        assert_eq!(rows.len(), 9);
        assert!(rows[0].ends_with("0/11 complete · 3 more"), "{rows:?}");
    }

    #[test]
    fn a_long_row_ends_in_the_ellipsis_and_never_passes_the_pane() {
        let panel = TodoPanel::from_snapshot(&[item("pending", "한글로 아주 긴 할 일 항목의 이름입니다")], None);
        let rows = drawn(&panel, 2, 16, SymbolPreset::Unicode);
        assert_eq!(rows[1], "  ○ 한글로 아주…");
        let ascii = drawn(&panel, 2, 16, SymbolPreset::Ascii);
        assert!(ascii[1].ends_with("..."), "{ascii:?}");
    }
}
