//! Collapsed review cards for the authoritative diff appended by file tools.
//! No worktree read: the result remains accurate after subsequent edits and replay.
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::{
    theme::{Theme, changes::RowStyle},
    tool_line::{MAX_PREVIEW_CELLS, truncate_cells},
};

const MARKER: &str = "\n\nFile diff:\n```diff\n";
const MAX_DIFF_BYTES: usize = 128 * 1024;
const MAX_FILES: usize = 4;
const MAX_CODE_ROWS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditPreview {
    files: Vec<File>,
    file_count: usize,
    added: usize,
    removed: usize,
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
        added: 0,
        removed: 0,
    };
    let mut current = None::<File>;
    let mut hunk = Hunk::default();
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
            '+' => {
                preview.added += 1;
                file.added += 1;
            }
            '-' => {
                preview.removed += 1;
                file.removed += 1;
            }
            _ => continue,
        }
        let limit = if preview.file_count == 1 { available } else { per_file };
        if preview.file_count <= MAX_FILES && file.rows.len() < limit && stored < available {
            let body = truncate_cells(&line[1..].replace('\t', "    "), MAX_PREVIEW_CELLS);
            file.rows.push(Row { sign, number, body });
            stored += 1;
        }
    }
    if !hunk.finished() {
        return None;
    }
    if let Some(file) = current
        && preview.files.len() < MAX_FILES
    {
        preview.files.push(file);
    }
    (preview.file_count > 0).then(|| Box::new(preview))
}

impl EditPreview {
    pub(crate) fn lines(&self, theme: &Theme) -> Vec<Line<'static>> {
        let quiet = Style::default().fg(theme.core.muted);
        let title = Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD);
        let changes = RowStyle::for_theme(theme, quiet, || true);
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!(
                    "{} {}  ",
                    self.file_count,
                    if self.file_count == 1 { "file" } else { "files" }
                ),
                quiet,
            ),
            Span::styled(format!("+{}", self.added), changes.of("+x")),
            Span::styled(" / ", quiet),
            Span::styled(format!("-{}", self.removed), changes.of("-x")),
        ])];
        for file in &self.files {
            let path = match (file.old.as_str(), file.new.as_str()) {
                ("/dev/null", new) => format!("Created {new}"),
                (old, "/dev/null") => format!("Deleted {old}"),
                (old, new) if old != new => format!("{old} → {new}"),
                (_, new) if file.added + file.removed == 0 => format!("{new} (no text changes)"),
                (_, new) => new.into(),
            };
            let mut head = vec![Span::styled(path, title)];
            if self.file_count > 1 && file.added + file.removed > 0 {
                head.push(Span::raw("  "));
                head.push(Span::styled(format!("+{}", file.added), changes.of("+x")));
                head.push(Span::styled(" / ", quiet));
                head.push(Span::styled(format!("-{}", file.removed), changes.of("-x")));
            }
            lines.push(Line::from(head));
            for row in &file.rows {
                let tone = if row.sign == '+' {
                    changes.of("+x")
                } else {
                    changes.of("-x")
                };
                let mut spans = vec![Span::styled(format!("{}{} │ ", row.sign, row.number), tone)];
                spans.extend(highlight(&row.body, theme));
                lines.push(Line::from(spans));
            }
            let hidden = (file.added + file.removed).saturating_sub(file.rows.len());
            if hidden > 0 {
                lines.push(Line::from(Span::styled(
                    format!("… {hidden} more changed lines"),
                    quiet,
                )));
            }
        }
        if self.file_count > self.files.len() {
            lines.push(Line::from(Span::styled(
                format!("… {} more files", self.file_count - self.files.len()),
                quiet,
            )));
        }
        lines
    }
}

/// Small, bounded lexical accents for inline snippets; not a language parser.
/// Keep unknown tokens verbatim and let the gutter carry the change's color.
fn highlight(line: &str, theme: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        let (end, color) = if rest.starts_with("//") {
            (rest.len(), theme.core.muted)
        } else if matches!(first, '"' | '\'' | '`') {
            let mut escaped = false;
            let end = rest
                .char_indices()
                .skip(1)
                .find_map(|(offset, ch)| {
                    if escaped {
                        escaped = false;
                        None
                    } else if ch == '\\' {
                        escaped = true;
                        None
                    } else {
                        (ch == first).then_some(offset + ch.len_utf8())
                    }
                })
                .unwrap_or(rest.len());
            (end, theme.core.warning)
        } else if first.is_alphanumeric() || first == '_' {
            let end = rest
                .char_indices()
                .find(|(_, c)| !c.is_alphanumeric() && *c != '_')
                .map_or(rest.len(), |(i, _)| i);
            let color = if first.is_ascii_digit() || matches!(&rest[..end], "true" | "false" | "null" | "None") {
                theme.core.warning
            } else if matches!(
                &rest[..end],
                "fn" | "let"
                    | "mut"
                    | "pub"
                    | "struct"
                    | "enum"
                    | "impl"
                    | "use"
                    | "type"
                    | "def"
                    | "function"
                    | "const"
                    | "class"
                    | "import"
                    | "return"
                    | "if"
                    | "else"
                    | "for"
                    | "match"
                    | "async"
                    | "await"
                    | "package"
                    | "func"
            ) {
                theme.core.accent
            } else {
                theme.core.text
            };
            (end, color)
        } else {
            (first.len_utf8(), theme.core.text)
        };
        spans.push(Span::styled(rest[..end].to_string(), Style::default().fg(color)));
        rest = &rest[end..];
    }
    spans
}
