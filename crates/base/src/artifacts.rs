//! Per-session artifact store for output that does not fit inline.
//!
//! A long tool result is kept whole on disk and identified by a small numeric
//! id, so the transcript can carry a bounded head and tail plus a
//! `artifact://{id}` pointer the model can read back with line selectors. Files
//! live under `~/.horon/artifacts/<session>/` and are bounded twice: one
//! file is cut to its first and last 8 MiB, and a session's total is capped so
//! a runaway command cannot fill the disk.
//!
//! The TUI reads this layout for its `/artifact` command
//! (`crates/tui/src/artifact.rs`) and never writes it. A change to the file
//! names here is a change there.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use crate::storage;

/// A single artifact keeps this much of over-long text before the middle is
/// dropped: 8 MiB from the start plus 8 MiB from the end.
const ARTIFACT_KEEP_BYTES: usize = 8 * 1024 * 1024;
/// Per-session ceiling over every `*.log` artifact.
const SESSION_CAP_BYTES: u64 = 256 * 1024 * 1024;
const ARTIFACT_SUFFIX: &str = ".log";

/// The directory holding one session's artifacts.
///
/// `session_id` lands in a path, so it is validated to the alphabet the session
/// store itself uses; anything else could name a parent directory.
pub(crate) fn session_dir(session_id: &str) -> Result<PathBuf> {
    let valid = !session_id.is_empty()
        && session_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if !valid {
        anyhow::bail!("Invalid session id for artifacts: '{session_id}'");
    }
    Ok(storage::horon_agent_dir()?.join("artifacts").join(session_id))
}

/// Keep the id-safe prefix of a tool name so a file says where it came from.
fn sanitize_tool(tool: &str) -> String {
    let mut name: String = tool
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(64)
        .collect();
    if name.is_empty() {
        name.push_str("tool");
    }
    name
}

/// What a session's folder holds.
struct Folder {
    /// The id of the next artifact.
    next: u64,
    /// The size of all artifacts together.
    bytes: u64,
}

/// The folders this process saves to. Listing one takes as long as the session
/// is old, so it happens once and not for every tool result.
static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Folder>>> = LazyLock::new(Mutex::default);

fn folders() -> MutexGuard<'static, HashMap<PathBuf, Folder>> {
    FOLDERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forget the folder of a session that ended.
pub fn forget_session(session_id: &str) {
    if let Ok(dir) = session_dir(session_id) {
        folders().remove(&dir);
    }
}

/// Take the next id in `dir`, which exists afterwards.
fn take_id(dir: &Path) -> Result<u64> {
    let mut folders = folders();
    if let Some(folder) = folders.get_mut(dir) {
        folder.next += 1;
        return Ok(folder.next - 1);
    }
    fs::create_dir_all(dir).with_context(|| format!("create artifact directory {}", dir.display()))?;
    let kept = list(dir);
    let id = kept.iter().map(|artifact| artifact.id + 1).max().unwrap_or(0);
    let bytes = kept.iter().map(|artifact| artifact.size).sum();
    folders.insert(dir.to_path_buf(), Folder { next: id + 1, bytes });
    Ok(id)
}

/// Save `text` as the next artifact for `session_id` and return its id.
///
/// Ids are allocated by incrementing the largest numeric prefix present, so a
/// restart continues after the artifacts already on disk instead of reusing an
/// id a transcript may still point at.
pub fn save(session_id: &str, tool: &str, text: &str) -> Result<u64> {
    save_with_file_cap(session_id, tool, text, None)
}

/// Save a shared tool preview's original, with an optional lower file cap.
pub fn save_with_file_cap(session_id: &str, tool: &str, text: &str, cap_mib: Option<usize>) -> Result<u64> {
    let dir = session_dir(session_id)?;
    let tool = sanitize_tool(tool);
    let mut recreated = false;
    loop {
        let id = take_id(&dir)?;
        let path = dir.join(format!("{id}.{tool}{ARTIFACT_SUFFIX}"));
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            // Another process saves for this session too, or removed its folder.
            Err(error)
                if error.kind() == ErrorKind::AlreadyExists || (error.kind() == ErrorKind::NotFound && !recreated) =>
            {
                recreated |= error.kind() == ErrorKind::NotFound;
                folders().remove(&dir);
                continue;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("create artifact {}", path.display()));
            }
        };
        let written =
            write_bounded(&mut file, text, cap_mib).with_context(|| format!("write artifact {}", path.display()))?;
        drop(file);
        let mut folders = folders();
        if let Some(folder) = folders.get_mut(&dir) {
            folder.bytes += written;
            if folder.bytes > SESSION_CAP_BYTES {
                // Under the lock, so that nobody takes an id from a listing that
                // is being shortened.
                folder.bytes = enforce_session_cap(&dir);
            }
        }
        return Ok(id);
    }
}

/// The path of artifact `id` for `session_id`.
pub fn path(session_id: &str, id: u64) -> Result<PathBuf> {
    let dir = session_dir(session_id)?;
    if let Ok(entries) = fs::read_dir(&dir) {
        let prefix = format!("{id}.");
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && name.ends_with(ARTIFACT_SUFFIX) {
                return Ok(entry.path());
            }
        }
    }
    anyhow::bail!("Artifact {id} not found for this session")
}

/// The id, tool and size of every artifact `session_id` keeps, oldest first.
pub fn saved(session_id: &str) -> Result<Vec<(u64, String, u64)>> {
    let mut saved: Vec<_> = list(&session_dir(session_id)?)
        .into_iter()
        .map(|artifact| {
            let name = artifact.path.file_stem().unwrap_or_default().to_string_lossy();
            let tool = name.split_once('.').map_or("", |(_, tool)| tool).to_owned();
            (artifact.id, tool, artifact.size)
        })
        .collect();
    saved.sort_unstable();
    Ok(saved)
}

/// Return `text` inline when it fits `inline_budget`; otherwise keep the head
/// and tail inline and point at the full saved artifact.
pub fn spill(session_id: &str, tool: &str, text: &str, inline_budget: usize) -> String {
    if text.len() <= inline_budget {
        return text.to_string();
    }
    let (clipped, _) = horon_agent_core::util::head_tail(text, inline_budget);
    match save(session_id, tool, text) {
        Ok(id) => format!("{clipped}\n[raw output: artifact://{id}]"),
        Err(error) => format!("{clipped}\n[Full output was not saved (artifact write failed: {error})]"),
    }
}

/// One artifact on disk.
struct Artifact {
    id: u64,
    path: PathBuf,
    size: u64,
}

fn list(dir: &Path) -> Vec<Artifact> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(ARTIFACT_SUFFIX)?;
            Some(Artifact {
                id: stem.split('.').next()?.parse().ok()?,
                path: entry.path(),
                size: entry.metadata().map_or(0, |metadata| metadata.len()),
            })
        })
        .collect()
}

/// Write `text`, cut to the cap, and return how many bytes that took.
fn write_bounded(file: &mut std::fs::File, text: &str, cap_mib: Option<usize>) -> Result<u64> {
    let file_cap = cap_mib.map_or(ARTIFACT_KEEP_BYTES * 2, |mib| mib.clamp(1, 16) * 1024 * 1024);
    if text.len() <= file_cap {
        file.write_all(text.as_bytes())?;
        return Ok(text.len() as u64);
    }
    let keep = cap_mib.map_or(ARTIFACT_KEEP_BYTES, |_| (file_cap - 160) / 2);
    let head_end = floor_char_boundary(text, keep);
    let head_end = match text[..head_end].rfind('\n') {
        Some(newline) => newline + 1,
        None => head_end,
    };
    let tail_offset = text.len() - keep;
    let mut tail_start = if cap_mib.is_some() {
        text.ceil_char_boundary(tail_offset)
    } else {
        floor_char_boundary(text, tail_offset)
    };
    if let Some(offset) = text[tail_start..].find('\n') {
        tail_start += offset + 1;
    }
    let tail_start = tail_start.max(head_end);
    let dropped = text.len() - head_end - (text.len() - tail_start);
    file.write_all(&text.as_bytes()[..head_end])?;
    if !text[..head_end].ends_with('\n') {
        file.write_all(b"\n")?;
    }
    if cap_mib.is_some() {
        writeln!(
            file,
            "[ARTIFACT TRUNCATED: {} bytes total, {} elided from the middle]",
            text.len(),
            dropped
        )?;
    } else {
        writeln!(
            file,
            "[ARTIFACT TRUNCATED: kept first 8 MiB + last 8 MiB of {}; {} elided from the middle]",
            text.len(),
            dropped
        )?;
    }
    file.write_all(&text.as_bytes()[tail_start..])?;
    Ok(file.stream_position()?)
}

fn floor_char_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Delete the lowest-id artifacts until the session is back under its cap, and
/// return how many bytes are left.
fn enforce_session_cap(dir: &Path) -> u64 {
    let mut artifacts = list(dir);
    let mut total: u64 = artifacts.iter().map(|artifact| artifact.size).sum();
    artifacts.sort_by_key(|artifact| artifact.id);
    for artifact in artifacts {
        if total <= SESSION_CAP_BYTES {
            break;
        }
        if fs::remove_file(&artifact.path).is_ok() {
            total = total.saturating_sub(artifact.size);
        }
    }
    total
}

#[cfg(test)]
#[path = "artifacts_tests.rs"]
mod tests;
