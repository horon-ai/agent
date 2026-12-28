use crate::args::OutlineArgs;
use crate::context::HarnessContext;
use crate::structure::{StructureItem, extract_file_structure};
use crate::workspace::{
    disambiguate_display_path, every_file, normalize_display_path, read_text_file, relative_raw_bytes,
};
use anyhow::{Result, anyhow, bail};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct OutlineResult {
    pub root: String,
    pub path: String,
    pub language: String,
    pub role: String,
    pub total_lines: usize,
    pub structure: OutlineStructure,
    pub context_applied: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OutlineStructure {
    pub items: Vec<StructureItem>,
    pub omitted_count: usize,
}

pub fn run_outline(root: &Path, args: &OutlineArgs) -> Result<OutlineResult> {
    let file_path = resolve_outline_path(root, &args.file);
    // Display-path resolution runs BEFORE the verbatim exists() fast path
    // (it is a no-op for requests without U+FFFD): the disambiguated display
    // paths emitted by grep/find/trace are this tool's addressing contract,
    // so a real file literally named like another file's disambiguated
    // display (e.g. a decoy named `a\u{FFFD}.txt#b=ff` next to b"a\xff.txt")
    // must not hijack that display. The decoy stays reachable through its
    // own emitted display (`a\u{FFFD}.txt#b=ff#b=-`), and verbatim requests
    // still win whenever they do not clash with an emitted display.
    let file_path = if let Some(native) = resolve_display_disambiguated_path(root, &args.file) {
        native
    } else if file_path.exists() {
        file_path
    } else {
        bail!(file_not_found_error(root, &args.file, &file_path));
    };
    if !file_path.is_file() {
        bail!("not a file: {}", file_path.display());
    }

    let text =
        read_text_file(&file_path).ok_or_else(|| anyhow!("file is binary or unreadable: {}", file_path.display()))?;
    let display_path = normalize_display_path(root, &file_path);
    let structure = extract_file_structure(&file_path, &display_path, &text);
    // Emit the disambiguated form so non-UTF-8 outline paths stay unique and
    // round-trippable, matching grep/find/trace output.
    let output_path = disambiguate_display_path(&display_path, relative_raw_bytes(root, &file_path).as_deref());
    let total_lines = text.lines().count().max(1);
    let context = HarnessContext::load(args.context_json.as_deref())?;

    let (max_items, context_applied) = if let Some(max_items) = args.max_items {
        (max_items, None)
    } else if let Some(context) = &context {
        let familiarity = context.file_familiarity(&output_path);
        if familiarity.structure_confidence >= 0.8
            && familiarity.current_version_confidence >= 0.6
            && familiarity.prune_confidence >= 0.7
        {
            (8, Some("compressed repeated outline from harness context".to_string()))
        } else {
            (usize::MAX, None)
        }
    } else {
        (usize::MAX, None)
    };
    let shown_items = structure.items.iter().take(max_items).cloned().collect::<Vec<_>>();
    let omitted_count = structure.items.len().saturating_sub(shown_items.len());

    Ok(OutlineResult {
        root: root.display().to_string(),
        path: output_path,
        language: structure.language,
        role: structure.role,
        total_lines,
        structure: OutlineStructure {
            items: shown_items,
            omitted_count,
        },
        context_applied,
    })
}

fn resolve_outline_path(root: &Path, file: &str) -> PathBuf {
    let path = Path::new(file);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    joined.components().collect()
}

/// Resolve a display-disambiguated path (one containing U+FFFD, optionally
/// with the `#b=` byte suffix appended by `disambiguate_display_path`) back
/// to the native path of the file it names. Returns None when the request
/// does not look like a disambiguated path or no workspace file matches.
fn resolve_display_disambiguated_path(root: &Path, requested: &str) -> Option<PathBuf> {
    if !requested.contains('\u{FFFD}') {
        return None;
    }
    // Exact disambiguated-display matches take precedence over bare lossy
    // matches: `a\u{FFFD}.rs#b=ff` is the collider's emitted display, and it
    // must resolve to the collider even when a decoy file is literally named
    // `a\u{FFFD}.rs#b=ff` (that decoy's own display is
    // `a\u{FFFD}.rs#b=ff#b=-`, which is what selects it exactly).
    let mut exact = None;
    let mut lossy = None;
    let mut lossy_ambiguous = false;
    for entry in every_file(root, true) {
        if entry.display_path() == requested {
            if exact.is_some() {
                // Displays are injective per file; two exact matches would
                // mean a scheme bug. Refuse to guess.
                return None;
            }
            exact = Some(entry.path);
        } else if entry.relative_path == requested {
            if lossy.is_some() {
                lossy_ambiguous = true;
            }
            lossy = Some(entry.path);
        }
    }
    // Accept the bare lossy form only when it is unambiguous.
    exact.or(if lossy_ambiguous { None } else { lossy })
}

fn file_not_found_error(root: &Path, requested: &str, resolved: &Path) -> String {
    let mut message = format!("file not found: {}", resolved.display());
    let suggestions = suggest_similar_files(root, requested);
    if !suggestions.is_empty() {
        message.push_str("\n\ndid you mean:");
        for suggestion in suggestions {
            message.push_str("\n  ");
            message.push_str(&suggestion);
        }
    }
    message
}

/// Find workspace files whose name matches the requested file name so a
/// mistyped or moved path yields actionable suggestions instead of a dead end.
fn suggest_similar_files(root: &Path, requested: &str) -> Vec<String> {
    const MAX_SUGGESTIONS: usize = 5;

    let requested_name = Path::new(requested)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let Some(requested_name) = requested_name else {
        return Vec::new();
    };
    let requested_stem = Path::new(&requested_name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase());

    let mut exact = Vec::new();
    let mut stem_matches = Vec::new();
    for entry in every_file(root, false) {
        let Some(name) = entry.path.file_name().map(|n| n.to_string_lossy()) else {
            continue;
        };
        if name == requested_name.as_str() {
            exact.push(entry.display_path());
        } else if let Some(requested_stem) = requested_stem.as_deref() {
            let stem = Path::new(name.as_ref())
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_ascii_lowercase());
            if stem.as_deref() == Some(requested_stem) {
                stem_matches.push(entry.display_path());
            }
        }
    }

    // Sort before truncation so suggestions are deterministic regardless of
    // filesystem directory-entry (readdir) order.
    exact.sort();
    stem_matches.sort();
    exact.extend(stem_matches);
    exact.truncate(MAX_SUGGESTIONS);
    exact
}

#[cfg(test)]
#[path = "outline_tests.rs"]
mod tests;
