//! Suffix resolution for a `read` path that does not exist.
//!
//! Agents often name a file by a path fragment they remember — `src/x.rs` for
//! `crates/k/src/x.rs` — and a plain "not found" wastes a turn on `find`.
//! Resolving the fragment by suffix is safe only when exactly one file matches:
//! guessing between two candidates would be worse than the error.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How many files with the same ending are worth naming in an error.
const MAX_CANDIDATES: usize = 5;

/// Finds the files under `cwd` whose relative path ends with `authored`, at
/// most [`MAX_CANDIDATES`]. One file is an answer; several are only candidates
/// to name, because an ambiguous fragment must not silently pick one.
///
/// The match is component-aligned, so `src/x.rs` matches `crates/k/src/x.rs`
/// but never `mysrc/x.rs`. Hidden files are searched; `.git` is skipped. The
/// walk gives up after `deadline` and returns nothing.
pub(crate) fn suffix_matches(cwd: &Path, authored: &str, deadline: Duration) -> Vec<PathBuf> {
    let needle = normalize(authored);
    if needle.is_empty() || needle == "." {
        return Vec::new();
    }
    let suffix = format!("/{needle}");
    let started = Instant::now();
    let mut found = Vec::new();

    let walker = ignore::WalkBuilder::new(cwd)
        .hidden(false)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();

    for entry in walker {
        if started.elapsed() > deadline {
            return Vec::new();
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(cwd) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative == needle || relative.ends_with(&suffix) {
            found.push(entry.path().to_path_buf());
            if found.len() == MAX_CANDIDATES {
                break;
            }
        }
    }
    found
}

/// `path` as a tool result names it: relative to `cwd`, or absolute outside it.
pub(crate) fn relative_display(cwd: &Path, path: &Path) -> String {
    path.strip_prefix(cwd)
        .unwrap_or(path)
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn normalize(authored: &str) -> String {
    let text = authored.replace('\\', "/");
    let mut rest = text.as_str();
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    rest.trim_end_matches('/').to_string()
}
