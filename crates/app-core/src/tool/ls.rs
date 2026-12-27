use super::{Tool, ToolContext, ToolEffects, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;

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
    depth: usize,
    /// Why this directory's own entries are missing from the listing.
    unread: Option<String>,
}

/// The names a listing leaves out.
///
/// Patterns are compiled once per call. A plain name, which every default is,
/// needs only a comparison.
struct Ignore {
    names: Vec<String>,
    globs: Vec<glob::Pattern>,
}

impl Ignore {
    fn new(extra: Option<Vec<String>>) -> Self {
        let names: Vec<String> = extra.into_iter().flatten().collect();
        let globs = names
            .iter()
            .filter(|pattern| pattern.contains(['*', '?', '[']))
            .filter_map(|pattern| glob::Pattern::new(pattern).ok())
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
        let check_restricted = !crate::config::config().tools.restricted_paths.is_empty();

        let listed = tokio::task::spawn_blocking(move || {
            let mut entries: Vec<DirEntry> = Vec::new();
            let complete = collect_entries(
                &base,
                0,
                &ignore,
                working_dir.as_deref(),
                check_restricted,
                &mut entries,
            )?;
            Ok::<_, std::io::Error>((entries, complete))
        })
        .await?;
        let (entries, complete) = listed.map_err(|error| match error.kind() {
            ErrorKind::NotFound => anyhow::anyhow!("Directory not found: {base_path}"),
            ErrorKind::NotADirectory => anyhow::anyhow!("Not a directory: {base_path}"),
            _ => anyhow::anyhow!("Cannot list {base_path}: {error}"),
        })?;

        Ok(ToolOutput::new(render(&base_path, &entries, complete)))
    }
}

fn render(base_path: &str, entries: &[DirEntry], complete: bool) -> String {
    use std::fmt::Write as _;

    let mut output = String::with_capacity(base_path.len() + 64 + entries.len() * 32);
    output.push_str(base_path);
    output.push_str("/\n");
    for entry in entries {
        for _ in 0..entry.depth {
            output.push_str("  ");
        }
        output.push_str(&entry.name);
        if entry.is_dir {
            output.push('/');
        }
        if let Some(reason) = &entry.unread {
            output.push_str(" (not readable: ");
            output.push_str(reason);
            output.push(')');
        }
        output.push('\n');
    }
    let directories = entries.iter().filter(|entry| entry.is_dir).count();
    let files = entries.len() - directories;
    // Writing to a String cannot fail.
    let _infallible = if complete {
        write!(output, "\n{files} files, {directories} directories")
    } else {
        write!(
            output,
            "\n... truncated at {MAX_ENTRIES} entries\n{files} files, {directories} directories"
        )
    };
    output
}

/// List `dir` and what is below it, directories first, then by name.
///
/// Returns whether everything fit into [`MAX_ENTRIES`]. Only `dir` itself being
/// unreadable is an error; a directory below it is listed with the reason.
fn collect_entries(
    dir: &Path,
    depth: usize,
    ignore: &Ignore,
    working_dir: Option<&Path>,
    check_restricted: bool,
    entries: &mut Vec<DirEntry>,
) -> std::io::Result<bool> {
    let mut found: Vec<(bool, OsString)> = Vec::new();
    for item in std::fs::read_dir(dir)? {
        // An entry that disappears while it is read is not in the directory.
        let Ok(item) = item else { continue };
        let name = item.file_name();
        if ignore.covers(&name.to_string_lossy()) {
            continue;
        }
        if check_restricted && crate::approval_grants::restricted_path_match(&dir.join(&name), working_dir).is_some() {
            continue;
        }
        // The type comes with the directory read, without another call on the file.
        let is_file = !item.file_type().is_ok_and(|kind| kind.is_dir());
        found.push((is_file, name));
    }
    // Names are unique within a directory, so this order is total.
    found.sort_unstable();

    for (is_file, name) in found {
        if entries.len() >= MAX_ENTRIES {
            return Ok(false);
        }
        let below = (!is_file && depth < MAX_DEPTH).then(|| dir.join(&name));
        let index = entries.len();
        entries.push(DirEntry {
            name: name
                .into_string()
                .unwrap_or_else(|name| name.to_string_lossy().into_owned()),
            is_dir: !is_file,
            depth: depth + 1,
            unread: None,
        });
        let Some(below) = below else { continue };
        match collect_entries(&below, depth + 1, ignore, working_dir, check_restricted, entries) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(error) => entries[index].unread = Some(error.to_string()),
        }
    }
    Ok(true)
}

#[cfg(test)]
#[path = "ls_tests.rs"]
mod tests;
