use super::{Tool, ToolContext, ToolEffects, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 100;
/// Levels below the listed directory that are opened.
const MAX_DEPTH: usize = 5;
const DEFAULT_IGNORE: &[&str] = &[
    "node_modules",
    "__pycache__",
    ".git",
    "dist",
    "build",
    "target",
    ".next",
    ".nuxt",
    "venv",
    ".venv",
    "coverage",
    ".cache",
];

pub struct LsTool;

impl LsTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LsInput {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    ignore: Option<Vec<String>>,
    #[serde(default)]
    #[allow(dead_code)]
    intent: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    accept_large_output: Option<bool>,
}

struct DirEntry {
    name: String,
    is_dir: bool,
    /// Why this directory's own entries are missing from the listing.
    unopened: Option<Unopened>,
    /// Indices of this directory's own entries.
    entries: Vec<usize>,
}

enum Unopened {
    Unreadable(String),
    /// It has more entries than the listing has room for.
    TooMany(usize),
}

/// What a call shows: entries found level by level, and the ones at the top.
struct Listing {
    entries: Vec<DirEntry>,
    top: Vec<usize>,
    /// Whether the listed directory itself has more than [`MAX_ENTRIES`].
    cut: bool,
}

/// The names a listing leaves out.
///
/// Patterns are compiled once per call. A plain name, which every default is,
/// needs only a comparison.
struct Ignore {
    names: Vec<String>,
    globs: Vec<crate::globs::Globs>,
}

impl Ignore {
    fn new(extra: Option<Vec<String>>) -> Self {
        let names: Vec<String> = extra.into_iter().flatten().collect();
        let globs = names
            .iter()
            .filter(|pattern| pattern.contains(['*', '?', '[', '{']))
            .filter_map(|pattern| crate::globs::Globs::new(pattern).ok())
            .collect();
        Self { names, globs }
    }

    fn covers(&self, name: &str) -> bool {
        name.starts_with('.')
            || DEFAULT_IGNORE.contains(&name)
            || self.names.iter().any(|ignored| ignored == name)
            || self.globs.iter().any(|pattern| pattern.matches(name))
    }
}

#[async_trait]
impl Tool for LsTool {
    fn name(&self) -> &str {
        "ls"
    }

    fn description(&self) -> &str {
        "List directory contents."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read()
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "path": {
                    "type": "string",
                    "description": "Directory path."
                },
                "ignore": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Ignore patterns."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("ls", &input, &ctx)?;
        let params: LsInput = serde_json::from_value(input)?;

        let base_path = params.path.unwrap_or_else(|| ".".to_string());
        let base = ctx.resolve_path(Path::new(&base_path));
        let ignore = Ignore::new(params.ignore);
        let working_dir = ctx.working_dir.clone();
        let withheld = std::sync::Arc::new(crate::restricted_paths::Withheld::default());
        let restricted = withheld.clone();

        let listed = tokio::task::spawn_blocking(move || {
            let visible = |dir: &Path, name: &OsStr| {
                !ignore.covers(&name.to_string_lossy())
                    && !(restricted.active() && restricted.covers(&dir.join(name), working_dir.as_deref()))
            };
            collect_entries(&base, visible)
        })
        .await?;
        let listing = listed.map_err(|error| match error.kind() {
            ErrorKind::NotFound => anyhow::anyhow!("Directory not found: {base_path}"),
            ErrorKind::NotADirectory => anyhow::anyhow!("Not a directory: {base_path}"),
            _ => anyhow::anyhow!("Cannot list {base_path}: {error}"),
        })?;

        let mut shown = render(&base_path, &listing);
        shown.push_str(withheld.note());
        Ok(ToolOutput::new(shown))
    }
}

fn render(base_path: &str, listing: &Listing) -> String {
    let mut output = String::with_capacity(base_path.len() + 64 + listing.entries.len() * 32);
    output.push_str(base_path);
    output.push_str("/\n");
    let mut collapsed = false;
    let mut waiting: Vec<(usize, usize)> = listing.top.iter().rev().map(|index| (*index, 1)).collect();
    while let Some((index, depth)) = waiting.pop() {
        let entry = &listing.entries[index];
        for _ in 0..depth {
            output.push_str("  ");
        }
        output.push_str(&entry.name);
        if entry.is_dir {
            output.push('/');
        }
        match &entry.unopened {
            Some(Unopened::Unreadable(reason)) => output.push_str(&format!(" (not readable: {reason})")),
            Some(Unopened::TooMany(count)) => {
                collapsed = true;
                output.push_str(&format!(" ({count} entries)"));
            }
            None => {}
        }
        output.push('\n');
        waiting.extend(entry.entries.iter().rev().map(|index| (*index, depth + 1)));
    }
    if listing.cut {
        output.push_str(&format!("\n... truncated at {MAX_ENTRIES} entries"));
    }
    if collapsed {
        output.push_str("\n... a directory with its number of entries is not opened here; list it by its path");
    }
    let directories = listing.entries.iter().filter(|entry| entry.is_dir).count();
    let files = listing.entries.len() - directories;
    output.push_str(&format!("\n{files} files, {directories} directories"));
    output
}

/// List `base` and what is below it, directories first, then by name.
///
/// Levels are read from the top down and a directory is opened only while all
/// of its entries still fit into [`MAX_ENTRIES`]. One large directory therefore
/// can't push its neighbours out of the listing. Only `base` itself being
/// unreadable is an error; a directory below it is listed with the reason.
fn collect_entries(base: &Path, visible: impl Fn(&Path, &OsStr) -> bool) -> std::io::Result<Listing> {
    let mut found = read_level(base, &visible)?;
    let cut = found.len() > MAX_ENTRIES;
    found.truncate(MAX_ENTRIES);
    let mut entries = Vec::new();
    let mut level = Vec::new();
    let top = add_entries(&mut entries, &mut level, base, found);
    for _ in 0..MAX_DEPTH {
        for (index, dir) in std::mem::take(&mut level) {
            match read_level(&dir, &visible) {
                Ok(found) if entries.len() + found.len() <= MAX_ENTRIES => {
                    entries[index].entries = add_entries(&mut entries, &mut level, &dir, found);
                }
                Ok(found) => entries[index].unopened = Some(Unopened::TooMany(found.len())),
                Err(error) => entries[index].unopened = Some(Unopened::Unreadable(error.to_string())),
            }
        }
    }
    Ok(Listing { entries, top, cut })
}

/// Append the entries of `dir`, and to `level` the directories among them.
fn add_entries(
    entries: &mut Vec<DirEntry>,
    level: &mut Vec<(usize, PathBuf)>,
    dir: &Path,
    found: Vec<(bool, OsString)>,
) -> Vec<usize> {
    let first = entries.len();
    for (is_file, name) in found {
        if !is_file {
            level.push((entries.len(), dir.join(&name)));
        }
        entries.push(DirEntry {
            name: name
                .into_string()
                .unwrap_or_else(|name| name.to_string_lossy().into_owned()),
            is_dir: !is_file,
            unopened: None,
            entries: Vec::new(),
        });
    }
    (first..entries.len()).collect()
}

/// The visible entries of one directory as (is a file, name), in listing order.
fn read_level(dir: &Path, visible: &impl Fn(&Path, &OsStr) -> bool) -> std::io::Result<Vec<(bool, OsString)>> {
    let mut found: Vec<(bool, OsString)> = Vec::new();
    for item in std::fs::read_dir(dir)? {
        // An entry that disappears while it is read is not in the directory.
        let Ok(item) = item else { continue };
        let name = item.file_name();
        if visible(dir, &name) {
            // The type comes with the directory read, without another call on the file.
            let is_file = !item.file_type().is_ok_and(|kind| kind.is_dir());
            found.push((is_file, name));
        }
    }
    // Names are unique within a directory, so this order is total.
    found.sort_unstable();
    Ok(found)
}

#[cfg(test)]
#[path = "ls_tests.rs"]
mod tests;
