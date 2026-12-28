//! Jupyter notebooks as text the model can read and edit.
//!
//! A notebook is JSON: its code is escaped strings, and megabytes of image data
//! can lie between two cells. `read` shows the cells the way Jupytext writes
//! them, and `edit` and `write` take that text back. Only cells that changed are
//! written anew. Every other byte stays as it was, so a number in an output
//! never comes back rounded and a diff shows only the change.

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

const KINDS: [&str; 3] = ["code", "markdown", "raw"];

/// Outputs shown per cell and per notebook, in bytes.
const CELL_OUTPUT: usize = 2_000;
const ALL_OUTPUT: usize = 16_000;

/// What a new notebook starts from.
const EMPTY: &str = "{\n \"cells\": [],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}\n";

pub(super) struct Notebook {
    json: String,
    /// The `cells` array in `json`.
    array: Range<usize>,
    cells: Vec<Cell>,
    /// Whether this format version names its cells.
    has_ids: bool,
}

struct Cell {
    /// The cell in the notebook's JSON.
    range: Range<usize>,
    kind: String,
    /// `id=<id>`, or `n=<position>` where the notebook gives no usable id.
    key: String,
    source: String,
}

#[derive(Deserialize)]
struct Layout<'a> {
    #[serde(borrow)]
    cells: &'a RawValue,
    nbformat: u64,
    #[serde(default)]
    nbformat_minor: u64,
}

#[derive(Deserialize)]
struct CellBody {
    cell_type: String,
    #[serde(default)]
    id: Option<String>,
    source: Text,
}

/// Read only to describe the outputs, which can be large.
#[derive(Deserialize)]
struct CellOutputs {
    #[serde(default)]
    outputs: Vec<Output>,
}

/// Notebooks store text as one string or as its lines.
#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    Whole(String),
    Lines(Vec<String>),
}

impl Text {
    fn join(self) -> String {
        match self {
            Self::Whole(text) => text,
            Self::Lines(lines) => lines.concat(),
        }
    }
}

#[derive(Deserialize)]
struct Output {
    #[serde(default)]
    text: Option<Text>,
    #[serde(default)]
    data: Map<String, Value>,
    #[serde(default)]
    ename: Option<String>,
    #[serde(default)]
    evalue: Option<String>,
}

/// `content` as the model sees it, and the notebook it belongs to.
///
/// Anything but a notebook comes back unchanged, and so does a notebook whose
/// cells cannot be shown without loss: an old format, broken JSON, or a cell that
/// itself contains a line that looks like a cell heading.
pub(super) fn open(path: &Path, content: String) -> (String, Option<Notebook>) {
    if !is_notebook(path) {
        return (content, None);
    }
    let Some((array, cells, has_ids)) = layout(&content) else {
        return (content, None);
    };
    let notebook = Notebook {
        json: content,
        array,
        cells,
        has_ids,
    };
    (notebook.text(), Some(notebook))
}

/// The file content for `text`, which `open` gave out or the model changed.
pub(super) fn file_content<'a>(notebook: Option<&Notebook>, text: &'a str) -> Result<Cow<'a, str>> {
    match notebook {
        Some(notebook) => notebook.with_text(text).map(Cow::Owned),
        None => Ok(Cow::Borrowed(text)),
    }
}

/// The content on disk that `text` was opened from.
pub(super) fn original<'a>(notebook: Option<&'a Notebook>, text: &'a str) -> &'a str {
    notebook.map_or(text, |notebook| notebook.json.as_str())
}

/// The JSON for a notebook that is written whole as cells, keeping what `old`
/// has for the cells that stay. `None` when `content` is not in that form.
pub(super) fn written_as_cells(path: &Path, content: &str, old: Option<&str>) -> Result<Option<String>> {
    if !is_notebook(path) || !content.lines().next().is_some_and(|line| heading(line).is_some()) {
        return Ok(None);
    }
    let kept = old.and_then(|old| open(path, old.to_string()).1);
    let base = kept.or_else(|| open(path, EMPTY.to_string()).1);
    base.map(|base| base.with_text(content)).transpose()
}

/// Whether `content` would leave a notebook file that no program can open.
pub(super) fn is_unreadable(path: &Path, content: &str) -> bool {
    is_notebook(path) && serde_json::from_str::<serde::de::IgnoredAny>(content).is_err()
}

fn is_notebook(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("ipynb"))
}

/// The kind and the key of a cell heading, `# %% [code] id=a1b2`.
fn heading(line: &str) -> Option<(&str, &str)> {
    let (kind, key) = line.strip_prefix("# %% [")?.split_once(']')?;
    KINDS.contains(&kind).then(|| (kind, key.trim()))
}

fn layout(json: &str) -> Option<(Range<usize>, Vec<Cell>, bool)> {
    let Ok(layout) = serde_json::from_str::<Layout>(json) else {
        return None;
    };
    if layout.nbformat != 4 {
        return None;
    }
    // Both values borrow from `json`, so their place in it is where they start.
    let place = |raw: &RawValue| {
        let start = raw.get().as_ptr() as usize - json.as_ptr() as usize;
        start..start + raw.get().len()
    };
    let Ok(raw_cells) = serde_json::from_str::<Vec<&RawValue>>(layout.cells.get()) else {
        return None;
    };
    let has_ids = layout.nbformat_minor >= 5;
    let mut seen = HashSet::new();
    let mut cells = Vec::with_capacity(raw_cells.len());
    for (index, raw) in raw_cells.into_iter().enumerate() {
        let Ok(body) = serde_json::from_str::<CellBody>(raw.get()) else {
            return None;
        };
        let source = body.source.join();
        if !KINDS.contains(&body.cell_type.as_str()) || source.lines().any(|line| heading(line).is_some()) {
            return None;
        }
        let id = body.id.filter(|id| valid_id(id) && seen.insert(id.clone()));
        cells.push(Cell {
            range: place(raw),
            kind: body.cell_type,
            key: id.map_or_else(|| format!("n={}", index + 1), |id| format!("id={id}")),
            source,
        });
    }
    Some((place(layout.cells), cells, has_ids))
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

impl Notebook {
    fn text(&self) -> String {
        let mut text = String::with_capacity(self.cells.iter().map(|cell| cell.source.len() + 32).sum());
        for cell in &self.cells {
            text.push_str(&format!("# %% [{}] {}\n{}\n", cell.kind, cell.key, cell.source));
        }
        text
    }

    /// The outputs in short form, for a reader that has seen the last cell.
    pub(super) fn outputs(&self) -> Option<String> {
        let mut shown = String::new();
        for cell in &self.cells {
            let Ok(body) = serde_json::from_str::<CellOutputs>(&self.json[cell.range.clone()]) else {
                continue;
            };
            let mut text = String::new();
            for output in body.outputs {
                describe(output, &mut text);
            }
            if text.is_empty() {
                continue;
            }
            let text = crate::message::printed_text(text);
            let cut = crate::util::truncate_str(&text, CELL_OUTPUT);
            shown.push_str(&format!("{}:\n{}", cell.key, cut.trim_end()));
            shown.push_str(if cut.len() < text.len() { "\n…\n" } else { "\n" });
            if shown.len() > ALL_OUTPUT {
                shown.push_str("… the outputs of later cells are left out\n");
                break;
            }
        }
        (!shown.is_empty()).then(|| format!("\n[Cell outputs, not part of the lines above]\n{shown}"))
    }

    fn with_text(&self, text: &str) -> Result<String> {
        let mut parts: Vec<(&str, &str, String)> = Vec::new();
        for line in text.split_inclusive('\n') {
            if let Some((kind, key)) = heading(line.trim_end_matches(['\r', '\n'])) {
                parts.push((kind, key, String::new()));
            } else if let Some((_, _, source)) = parts.last_mut() {
                source.push_str(line);
            } else if !line.trim().is_empty() {
                bail!(
                    "a notebook starts with a cell heading such as `# %% [code]`; the first line is {:?}",
                    line.trim_end()
                );
            }
        }

        let base = self.base_indent();
        let mut left: HashSet<&str> = self.cells.iter().map(|cell| cell.key.as_str()).collect();
        let mut taken = left.clone();
        let mut cells: Vec<Cow<'_, str>> = Vec::with_capacity(parts.len());
        for (kind, key, source) in &parts {
            // The newline that ends the last line belongs to the text, not the cell.
            let source = source.strip_suffix('\n').unwrap_or(source.as_str());
            let old = self.cells.iter().find(|cell| cell.key == *key && left.contains(key));
            if let Some(old) = old {
                left.remove(old.key.as_str());
                if old.kind == *kind && old.source == source {
                    cells.push(Cow::Borrowed(&self.json[old.range.clone()]));
                    continue;
                }
            }
            let cell = match old {
                Some(old) => serde_json::from_str(&self.json[old.range.clone()])?,
                None => self.new_cell(key, taken.insert(key)),
            };
            // Blank lines before the next heading only space the text out.
            let source = source.trim_end_matches('\n');
            cells.push(Cow::Owned(render(changed(cell, kind, source)?, base)?));
        }

        let joined = |separator: &str| cells.join(separator);
        let json = match self.cells.as_slice() {
            [] if cells.is_empty() => self.json.clone(),
            [] => self.splice(self.array.clone(), &format!("[\n  {}\n ]", joined(",\n  "))),
            [_, ..] if cells.is_empty() => self.splice(self.array.clone(), "[]"),
            [first, rest @ ..] => {
                let last = rest.last().unwrap_or(first);
                let separator = match rest.first() {
                    Some(second) => self.json[first.range.end..second.range.start].to_string(),
                    None if base.is_empty() => ",".to_string(),
                    None => format!(",\n{base}"),
                };
                self.splice(first.range.start..last.range.end, &joined(&separator))
            }
        };
        serde_json::from_str::<serde::de::IgnoredAny>(&json)
            .map_err(|error| anyhow!("the changed cells do not form a notebook: {error}"))?;
        Ok(json)
    }

    fn splice(&self, range: Range<usize>, new: &str) -> String {
        [&self.json[..range.start], new, &self.json[range.end..]].concat()
    }

    /// The whitespace before a cell; empty in a notebook written on one line.
    fn base_indent(&self) -> &str {
        let Some(first) = self.cells.first() else {
            return "  ";
        };
        let line = self.json[..first.range.start]
            .rsplit_once('\n')
            .map_or("", |(_, line)| line);
        if line.trim().is_empty() { line } else { "" }
    }

    /// A cell without content. It gets the id that `key` names when that is `free`.
    fn new_cell(&self, key: &str, free: bool) -> Value {
        let mut cell = json!({"metadata": {}});
        if self.has_ids {
            let wanted = key.strip_prefix("id=").filter(|id| free && valid_id(id));
            cell["id"] = wanted.map_or_else(|| crate::id::new_id("cell"), str::to_string).into();
        }
        cell
    }
}

/// `cell` with this kind and source, without the results of what it was before.
fn changed(mut cell: Value, kind: &str, source: &str) -> Result<Value> {
    let fields = cell.as_object_mut().ok_or_else(|| anyhow!("a cell is not an object"))?;
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    fields.insert("cell_type".into(), kind.into());
    fields.insert("source".into(), lines.into());
    if kind == "code" {
        fields.insert("outputs".into(), json!([]));
        fields.insert("execution_count".into(), Value::Null);
        fields.remove("attachments");
    } else {
        fields.remove("outputs");
        fields.remove("execution_count");
    }
    Ok(cell)
}

/// The cell as JSON in the notebook's own indentation.
fn render(cell: Value, base: &str) -> Result<String> {
    use serde::Serialize as _;

    if base.is_empty() {
        return Ok(cell.to_string());
    }
    // A cell lies two levels deep.
    let unit = &base[..base.len().div_ceil(2)];
    let mut bytes = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
    cell.serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, formatter))?;
    Ok(String::from_utf8(bytes)?.replace('\n', &format!("\n{base}")))
}

fn describe(output: Output, shown: &mut String) {
    if let Some(text) = output.text {
        push_line(shown, &text.join());
    }
    if let (Some(name), Some(message)) = (output.ename, output.evalue) {
        push_line(shown, &format!("{name}: {message}"));
    }
    for (kind, value) in output.data {
        match serde_json::from_value::<Text>(value) {
            Ok(text) if kind == "text/plain" => push_line(shown, &text.join()),
            Ok(text) => push_line(shown, &format!("[{kind}, {} bytes]", text.join().len())),
            Err(_) => push_line(shown, &format!("[{kind}]")),
        }
    }
}

fn push_line(shown: &mut String, text: &str) {
    shown.push_str(text.trim_end());
    shown.push('\n');
}

#[cfg(test)]
#[path = "notebook_tests.rs"]
mod tests;
