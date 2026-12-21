//! Collapsed review cards for the authoritative diff appended by file tools.
//! No worktree read: the result remains accurate after subsequent edits and replay.
//!
//! A file is a header row (its path, `+A -R`, and `new file` or `deleted` when
//! the diff says so) and one row per changed line: the line number, the sign,
//! then the code coloured by the file's language. The sign is always drawn, so
//! colour is never the only mark of a change. An added line sits on the added
//! face and a removed one on the removed face; where one removed line is
//! directly followed by one added line, the span between their common start and
//! common end is drawn on a stronger face, or underlined where the terminal
//! shows no backgrounds.
use std::ops::Range;

use horon_agent_tool_types::Language;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::{
    i18n::{self, ScreenKey},
    syntax::{Highlighter, Lang},
    theme::{Symbols, Theme},
    tool_line::{MAX_PREVIEW_CELLS, counted, truncate_cells},
};

const MARKER: &str = "\n\nFile diff:\n```diff\n";
const MAX_DIFF_BYTES: usize = 128 * 1024;
const MAX_FILES: usize = 4;
const MAX_CODE_ROWS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditPreview {
    files: Vec<File>,
    file_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct File {
    old: String,
    new: String,
    rows: Vec<Row>,
    added: usize,
    removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    sign: char,
    number: usize,
    body: String,
    /// Whether this row is half of a one-line edit: the only removed line of
    /// its run of changes and the added line right after it, or the reverse
    /// half of that pair. Only such a pair is compared inside the line.
    paired: bool,
}

/// The run of changed lines between two unchanged ones, as far as the pairing
/// of a one-line edit needs to know it.
#[derive(Default)]
struct Block {
    signs: [char; 2],
    len: usize,
    /// How many of its lines the preview keeps.
    kept: usize,
}

impl Block {
    fn push(&mut self, sign: char, kept: bool) {
        if let Some(slot) = self.signs.get_mut(self.len) {
            *slot = sign;
        }
        self.len += 1;
        self.kept += usize::from(kept);
    }

    /// Close the run: exactly one removed line and the added line after it,
    /// both kept, are the rows the file stored last.
    fn close(&mut self, file: Option<&mut File>) {
        if self.len == 2
            && self.kept == 2
            && self.signs == ['-', '+']
            && let Some(file) = file
        {
            for row in file.rows.iter_mut().rev().take(2) {
                row.paired = true;
            }
        }
        *self = Self::default();
    }
}

#[derive(Default)]
struct Hunk {
    old: usize,
    new: usize,
    old_left: usize,
    new_left: usize,
}

impl Hunk {
    fn start(line: &str) -> Option<Self> {
        fn range(value: &str, sign: char) -> Option<(usize, usize)> {
            let value = value.strip_prefix(sign)?;
            let (start, count) = value.split_once(',').unwrap_or((value, "1"));
            // A malformed or overflowing range cannot supply trusted line
            // numbers; decline the compact card and leave the raw output.
            let (Ok(start), Ok(count)) = (start.parse::<usize>(), count.parse::<usize>()) else {
                return None;
            };
            start.checked_add(count)?;
            (start > 0 || count == 0).then_some((start, count))
        }
        let mut parts = line.strip_prefix("@@ ")?.split_whitespace();
        let (old, old_left) = range(parts.next()?, '-')?;
        let (new, new_left) = range(parts.next()?, '+')?;
        (parts.next()? == "@@" && (old_left > 0 || new_left > 0)).then_some(Self {
            old,
            new,
            old_left,
            new_left,
        })
    }

    fn finished(&self) -> bool {
        self.old_left == 0 && self.new_left == 0
    }

    fn take(&mut self, sign: char) -> Option<usize> {
        let number = if sign == '-' { self.old } else { self.new };
        if matches!(sign, ' ' | '-') {
            self.old_left = self.old_left.checked_sub(1)?;
            self.old += 1;
        }
        if matches!(sign, ' ' | '+') {
            self.new_left = self.new_left.checked_sub(1)?;
            self.new += 1;
        }
        Some(number)
    }
}

fn path(header: &str, prefix: &str) -> Option<String> {
    if header == "/dev/null" {
        return Some(header.into());
    }
    // The producer quotes path control characters with Git escapes. Keep the
    // printable, quoted form rather than decoding a terminal control byte.
    let display = if let Some(quoted) = header.strip_prefix('"') {
        let stripped = quoted.strip_prefix(prefix)?.strip_suffix('"')?;
        format!("\"{}\"", truncate_cells(stripped, MAX_PREVIEW_CELLS - 2))
    } else {
        truncate_cells(header.strip_prefix(prefix)?, MAX_PREVIEW_CELLS)
    };
    (!display.is_empty() && !display.chars().any(char::is_control)).then_some(display)
}

pub(crate) fn collect(name: &str, output: &str, lines: usize) -> Option<Box<EditPreview>> {
    if lines == 0 || !matches!(name, "edit" | "write" | "replace" | "apply_patch") || output.len() > MAX_DIFF_BYTES {
        return None;
    }
    let (_, payload) = output.rsplit_once(MARKER)?;
    let diff = payload.strip_suffix("```\n")?;
    let mut scan = diff.lines();
    let mut preview = EditPreview {
        files: Vec::new(),
        file_count: 0,
    };
    let mut current = None::<File>;
    let mut hunk = Hunk::default();
    let mut block = Block::default();
    let available = lines.saturating_mul(3).min(MAX_CODE_ROWS);
    // Divide the budget up front, so a long first file cannot hide the first
    // changed line in every later file.
    let per_file = (available / MAX_FILES).max(1);
    let mut stored = 0;
    while let Some(line) = scan.next() {
        if line == "\\ No newline at end of file" {
            continue;
        }
        if hunk.finished()
            && let Some(old) = line.strip_prefix("--- ")
        {
            block.close(current.as_mut());
            if let Some(mut file) = current.take()
                && preview.files.len() < MAX_FILES
            {
                if preview.file_count == 1 {
                    file.rows.truncate(per_file);
                    stored = file.rows.len();
                }
                preview.files.push(file);
            }
            let new = scan.next()?.strip_prefix("+++ ")?;
            current = Some(File {
                old: path(old, "a/")?,
                new: path(new, "b/")?,
                rows: Vec::new(),
                added: 0,
                removed: 0,
            });
            preview.file_count += 1;
            continue;
        }
        let file = current.as_mut()?;
        if hunk.finished() {
            block.close(Some(file));
            hunk = Hunk::start(line)?;
            continue;
        }
        let sign = match line.as_bytes().first()? {
            b' ' => ' ',
            b'+' => '+',
            b'-' => '-',
            _ => return None,
        };
        let number = hunk.take(sign)?;
        match sign {
            '+' => file.added += 1,
            '-' => file.removed += 1,
            _ => {
                block.close(Some(file));
                continue;
            }
        }
        let limit = if preview.file_count == 1 { available } else { per_file };
        let keeps = preview.file_count <= MAX_FILES && file.rows.len() < limit && stored < available;
        if keeps {
            let body = truncate_cells(&line[1..].replace('\t', "    "), MAX_PREVIEW_CELLS);
            file.rows.push(Row {
                sign,
                number,
                body,
                paired: false,
            });
            stored += 1;
        }
        block.push(sign, keeps);
    }
    if !hunk.finished() {
        return None;
    }
    block.close(current.as_mut());
    if let Some(file) = current
        && preview.files.len() < MAX_FILES
    {
        preview.files.push(file);
    }
    (preview.file_count > 0).then(|| Box::new(preview))
}

/// One row of the preview and what it sits on. Rows start at the card's body
/// indent; the card's rail supplies it.
pub(crate) struct PreviewRow {
    pub(crate) line: Line<'static>,
    /// The face behind the row, when it has one of its own: an added or a
    /// removed line. Any other row sits on its card's face.
    pub(crate) face: Option<Color>,
    /// Columns a continuation row keeps: past the line number and the sign, so
    /// a long line wraps under its own code.
    pub(crate) indent: usize,
}

impl EditPreview {
    /// The rows of the preview.
    pub(crate) fn rows(&self, theme: &Theme, symbols: &Symbols, language: Language) -> Vec<PreviewRow> {
        let palette = Palette::of(theme);
        let mut rows = Vec::new();
        for file in &self.files {
            rows.push(PreviewRow {
                line: file_header(file, &palette, symbols, language),
                face: None,
                indent: 0,
            });
            let spell = if file.new == "/dev/null" { &file.old } else { &file.new };
            let mut highlighter = Highlighter::new(Lang::from_path(spell));
            let gutter = file.rows.iter().map(|row| digits(row.number)).max().unwrap_or(1);
            let marks = emphasis(&file.rows);
            for (row, mark) in file.rows.iter().zip(marks) {
                let (sign, tone, face, emph) = if row.sign == '+' {
                    ("+", palette.added, palette.added_face, palette.added_emph)
                } else {
                    ("-", palette.removed, palette.removed_face, palette.removed_emph)
                };
                let mut code = highlighter.line(&row.body, theme, palette.text);
                if let Some(range) = mark {
                    code = emphasize(code, range, emph);
                }
                let mut spans = Vec::with_capacity(code.len() + 4);
                spans.push(Span::styled(format!("{:>gutter$}", row.number), palette.muted));
                spans.push(Span::raw(" "));
                spans.push(Span::styled(sign, tone.add_modifier(Modifier::BOLD)));
                spans.push(Span::raw(" "));
                spans.extend(code);
                rows.push(PreviewRow {
                    line: Line::from(spans),
                    face,
                    indent: gutter + 3,
                });
            }
            let hidden = (file.added + file.removed).saturating_sub(file.rows.len());
            if hidden > 0 {
                rows.push(quiet_row(counted(language, ScreenKey::ToolMoreLines, hidden), &palette));
            }
        }
        if self.file_count > self.files.len() {
            rows.push(quiet_row(
                counted(language, ScreenKey::DiffMoreFiles, self.file_count - self.files.len()),
                &palette,
            ));
        }
        rows
    }
}

/// The styles one preview is drawn in, built once from the theme.
struct Palette {
    text: Style,
    muted: Style,
    added: Style,
    removed: Style,
    added_face: Option<Color>,
    removed_face: Option<Color>,
    added_emph: Style,
    removed_emph: Style,
}

impl Palette {
    fn of(theme: &Theme) -> Self {
        let backgrounds = theme.depth.has_backgrounds();
        let face = |color: Color| (backgrounds && color != Color::Reset).then_some(color);
        // Where no background shows, the changed span is underlined instead.
        let emph = |color: Color| {
            if backgrounds {
                Style::default().bg(color)
            } else {
                Style::default().add_modifier(Modifier::UNDERLINED)
            }
        };
        Self {
            text: Style::default().fg(theme.core.text),
            muted: Style::default().fg(theme.core.muted),
            added: Style::default().fg(theme.core.success),
            removed: Style::default().fg(theme.core.error),
            added_face: face(theme.surface.diff_add_bg),
            removed_face: face(theme.surface.diff_remove_bg),
            added_emph: emph(theme.surface.diff_add_emph),
            removed_emph: emph(theme.surface.diff_remove_emph),
        }
    }
}

fn quiet_row(text: String, palette: &Palette) -> PreviewRow {
    PreviewRow {
        line: Line::from(Span::styled(text, palette.muted)),
        face: None,
        indent: 0,
    }
}

/// `path  +A -R  new file`: what the file is and what changed in it.
fn file_header(file: &File, palette: &Palette, symbols: &Symbols, language: Language) -> Line<'static> {
    let (shown, word) = match (file.old.as_str(), file.new.as_str()) {
        ("/dev/null", new) => (new.to_string(), Some(ScreenKey::DiffNewFile)),
        (old, "/dev/null") => (old.to_string(), Some(ScreenKey::DiffDeletedFile)),
        (old, new) if old != new => (format!("{old} {} {new}", symbols.arrow), None),
        (_, new) => (new.to_string(), None),
    };
    let word = word.or((file.added + file.removed == 0).then_some(ScreenKey::DiffNoTextChanges));
    let mut spans = vec![Span::styled(shown, palette.text.add_modifier(Modifier::BOLD))];
    if file.added + file.removed > 0 {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(format!("+{}", file.added), palette.added));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(format!("-{}", file.removed), palette.removed));
    }
    if let Some(key) = word {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(i18n::screen(language, key), palette.text));
    }
    Line::from(spans)
}

fn digits(number: usize) -> usize {
    number.checked_ilog10().map_or(1, |log| log as usize + 1)
}

/// For each row, the characters of its code that changed against its partner.
///
/// Only a one-line edit is compared: the removed line and the added line right
/// after it, with the start and the end they share left alone. A pair that
/// shares nothing at either end is a rewritten line, and marking all of it
/// says nothing, so it stays unmarked.
fn emphasis(rows: &[Row]) -> Vec<Option<Range<usize>>> {
    let mut marks = vec![None; rows.len()];
    let mut index = 0;
    while index + 1 < rows.len() {
        let (removed, added) = (&rows[index], &rows[index + 1]);
        if removed.paired && added.paired && removed.sign == '-' && added.sign == '+' {
            let old: Vec<char> = removed.body.chars().collect();
            let new: Vec<char> = added.body.chars().collect();
            let shared = old.len().min(new.len());
            let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let end = old
                .iter()
                .rev()
                .zip(new.iter().rev())
                .take(shared - start)
                .take_while(|(a, b)| a == b)
                .count();
            if start + end > 0 {
                marks[index] = Some(start..old.len() - end);
                marks[index + 1] = Some(start..new.len() - end);
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    marks
}

/// `spans` with `mark` laid over the characters in `range`.
fn emphasize(spans: Vec<Span<'static>>, range: Range<usize>, mark: Style) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(spans.len() + 2);
    let mut at = 0;
    for span in spans {
        let length = span.content.chars().count();
        let (from, to) = (range.start.max(at), range.end.min(at + length));
        if from >= to {
            out.push(span);
        } else {
            let mut pieces = [(at, from, false), (from, to, true), (to, at + length, false)]
                .into_iter()
                .filter(|(start, end, _)| start < end);
            for (start, end, marked) in pieces.by_ref() {
                let text: String = span.content.chars().skip(start - at).take(end - start).collect();
                let style = if marked { span.style.patch(mark) } else { span.style };
                out.push(Span::styled(text, style));
            }
        }
        at += length;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;
    use crate::theme::depth::{ColorDepth, adapt};

    fn diff(files: &str) -> String {
        format!("edited\n\nFile diff:\n```diff\n{files}```\n")
    }

    const ONE_LINE_EDIT: &str =
        "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-let x = 1;\n+let x = 2;\n fn b() {}\n";

    fn rows_of(output: &str, theme: &Theme) -> Vec<PreviewRow> {
        let preview = collect("edit", output, 3).expect("a diff the card can draw");
        preview.rows(theme, &SymbolPreset::Unicode.symbols(), Language::En)
    }

    fn text(row: &PreviewRow) -> String {
        row.line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn marked(row: &PreviewRow, style: impl Fn(&Style) -> bool) -> String {
        row.line
            .spans
            .iter()
            .filter(|span| style(&span.style))
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn a_file_is_a_header_and_numbered_rows_with_signs_and_faces() {
        let theme = Theme::default();
        let rows = rows_of(&diff(ONE_LINE_EDIT), &theme);
        assert_eq!(text(&rows[0]), "src/lib.rs  +1 -1");
        assert_eq!(text(&rows[1]), "2 - let x = 1;");
        assert_eq!(text(&rows[2]), "2 + let x = 2;");
        assert_eq!(rows[1].face, Some(theme.surface.diff_remove_bg));
        assert_eq!(rows[2].face, Some(theme.surface.diff_add_bg));
        assert_eq!(rows[0].face, None);
        // A wrapped line continues under its own code, past the number and sign.
        assert_eq!(rows[1].indent, 1 + 3);
    }

    #[test]
    fn the_emphasis_covers_only_the_changed_span_of_a_one_line_edit() {
        let theme = Theme::default();
        let rows = rows_of(&diff(ONE_LINE_EDIT), &theme);
        let on = |color: Color| move |style: &Style| style.bg == Some(color);
        assert_eq!(marked(&rows[1], on(theme.surface.diff_remove_emph)), "1");
        assert_eq!(marked(&rows[2], on(theme.surface.diff_add_emph)), "2");
    }

    #[test]
    fn without_backgrounds_the_changed_span_is_underlined_and_no_face_is_drawn() {
        let theme = adapt(&Theme::default(), ColorDepth::Ansi16);
        let rows = rows_of(&diff(ONE_LINE_EDIT), &theme);
        let underlined = |style: &Style| style.add_modifier.contains(Modifier::UNDERLINED);
        assert_eq!(marked(&rows[1], underlined), "1");
        assert_eq!(marked(&rows[2], underlined), "2");
        assert_eq!(rows[1].face, None);
        assert!(rows[1].line.spans.iter().all(|span| span.style.bg.is_none()));
    }

    #[test]
    fn a_removed_line_followed_by_two_added_lines_is_not_compared() {
        let edit = "--- a/a.rs\n+++ b/a.rs\n@@ -1,1 +1,2 @@\n-let x = 1;\n+let x = 2;\n+let y = 3;\n";
        let theme = Theme::default();
        for row in rows_of(&diff(edit), &theme) {
            let on_emphasis = marked(&row, |style| {
                style.bg == Some(theme.surface.diff_add_emph) || style.bg == Some(theme.surface.diff_remove_emph)
            });
            assert_eq!(on_emphasis, "", "{:?}", text(&row));
        }
    }

    #[test]
    fn a_new_file_and_a_deleted_file_say_so_in_the_readers_language() {
        let created = "--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,2 @@\n+a\n+b\n";
        let rows = rows_of(&diff(created), &Theme::default());
        assert_eq!(text(&rows[0]), "src/new.rs  +2 -0  new file");
        assert_eq!(text(&rows[1]), "1 + a");
        let removed = "--- a/old.rs\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-a\n";
        let preview = collect("write", &diff(removed), 3).unwrap();
        let rows = preview.rows(&Theme::default(), &SymbolPreset::Unicode.symbols(), Language::Ko);
        assert_eq!(text(&rows[0]), "old.rs  +0 -1  삭제됨");
    }

    #[test]
    fn line_numbers_are_right_aligned_to_the_widest() {
        let edit = "--- a/a.rs\n+++ b/a.rs\n@@ -8,3 +8,3 @@\n a\n-b\n+c\n d\n@@ -98,1 +98,1 @@\n-e\n+f\n";
        let rows = rows_of(&diff(edit), &Theme::default());
        assert_eq!(text(&rows[1]), " 9 - b");
        assert_eq!(text(&rows[3]), "98 - e");
    }

    #[test]
    fn at_most_four_files_are_listed_and_the_rest_are_counted() {
        let mut files = String::new();
        for n in 0..6 {
            files.push_str(&format!("--- a/f{n}.rs\n+++ b/f{n}.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n"));
        }
        let rows = rows_of(&diff(&files), &Theme::default());
        let headers = rows.iter().filter(|row| text(row).contains(".rs  +1 -1")).count();
        assert_eq!(headers, 4);
        assert_eq!(text(rows.last().unwrap()), "+2 files");
    }

    #[test]
    fn code_is_coloured_by_the_language_of_the_path() {
        let theme = Theme::default();
        let rows = rows_of(&diff(ONE_LINE_EDIT), &theme);
        let keyword = rows[2].line.spans.iter().find(|span| span.content == "let").unwrap();
        assert_eq!(keyword.style.fg, Some(theme.surface.syntax_keyword));
        let text_file = ONE_LINE_EDIT.replace("lib.rs", "notes.txt");
        let rows = rows_of(&diff(&text_file), &theme);
        assert!(
            rows[2]
                .line
                .spans
                .iter()
                .all(|span| span.style.fg != Some(theme.surface.syntax_keyword))
        );
    }
}
