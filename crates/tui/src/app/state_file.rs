//! The file operations the client's own state files share.
//!
//! The notes file and the pins file are both JSON written by this client alone,
//! both replaced whole rather than edited in place, and both kept owner-only.
//! The sequence that makes that safe — create a private temporary file beside
//! the target, write it, flush it to the disk, rename it over the target — is
//! written once here, so the two files cannot drift into different durability
//! rules. Their locks differ (one is broken when its owner dies, the other is an
//! OS lock released with the handle), so each keeps its own.
//!
//! Every sentence a failure produces is built here and handed back as a
//! [`WriteFailure`]: the two callers wrap its text in their own fault type, and
//! the reader sees the same words either way.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Read a UTF-8 file only when it resolves to a regular file so a named pipe
/// (FIFO), socket, or device node never blocks the TUI event loop.
pub(crate) fn read_regular_file(path: &Path) -> io::Result<String> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    fs::read_to_string(path)
}

/// Write `bytes` beside `path` and rename them over it.
///
/// The temporary file is created owner-only and flushed before the rename, so a
/// reader sees either the old file or the whole new one, never a half-written
/// one, and a crash cannot leave the new name pointing at an empty file. A
/// failed write removes its temporary file rather than leaving it behind.
///
/// `fallback` names the temporary file when `path` has no file name of its own.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], fallback: &str) -> Result<(), WriteFailure> {
    let directory = path
        .parent()
        .ok_or_else(|| WriteFailure(format!("{} has no directory", path.display())))?;
    fs::create_dir_all(directory)
        .map_err(|error| WriteFailure(format!("cannot create {}: {error}", directory.display())))?;
    let temp = directory.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .map_or(fallback, |name| name.to_str().unwrap_or(fallback)),
        std::process::id()
    ));
    if let Err(error) = write_temp(&temp, bytes) {
        return Err(with_cleanup(error, &temp));
    }
    fs::rename(&temp, path).map_err(|error| {
        with_cleanup(
            WriteFailure(format!("cannot replace {}: {error}", path.display())),
            &temp,
        )
    })
}

/// The sentence a failed state-file write reports.
#[derive(Debug)]
pub(crate) struct WriteFailure(String);

impl From<WriteFailure> for String {
    fn from(failure: WriteFailure) -> Self {
        failure.0
    }
}

/// Add a failed temp-file cleanup to a write error, so neither goes unreported.
fn with_cleanup(error: WriteFailure, temp: &Path) -> WriteFailure {
    match discard(temp) {
        Some(cleanup) => WriteFailure(format!("{}; {cleanup}", error.0)),
        None => error,
    }
}

/// Remove a file that may not exist, reporting a failure that matters.
pub(crate) fn discard(path: &Path) -> Option<String> {
    match fs::remove_file(path) {
        Ok(()) => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(format!("{} could not be removed: {error}", path.display())),
    }
}

/// Create `temp` owner-only, write `bytes` and flush them.
fn write_temp(temp: &Path, bytes: &[u8]) -> Result<(), WriteFailure> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    horon_agent_sdk::private_fs::harden_credential_open(&mut options, temp)
        .map_err(|error| WriteFailure(format!("cannot prepare {}: {error}", temp.display())))?;
    let mut file = options
        .open(temp)
        .map_err(|error| WriteFailure(format!("cannot create {}: {error}", temp.display())))?;
    horon_agent_sdk::private_fs::set_permissions_owner_only_file(&file)
        .map_err(|error| WriteFailure(format!("cannot make {} private: {error}", temp.display())))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| WriteFailure(format!("cannot write {}: {error}", temp.display())))?;
    Ok(())
}

/// `<path>.corrupt`: where an unreadable state file is kept.
pub(crate) fn corrupt_path(path: &Path, fallback: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map_or_else(|| std::ffi::OsString::from(fallback), |name| name.to_os_string());
    name.push(".corrupt");
    path.with_file_name(name)
}

/// `<path>.lock`: the file that keeps two savers apart.
pub(crate) fn lock_path(path: &Path, fallback: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map_or_else(|| std::ffi::OsString::from(fallback), |name| name.to_os_string());
    name.push(".lock");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_file_readers_refuse_fifos_without_blocking() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("hang.fifo");
        if !std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|status| status.success() && fifo.exists())
        {
            return;
        }

        let err = read_regular_file(&fifo).expect_err("FIFO must be refused");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let replay_err = crate::recording::Recording::load(&fifo).expect_err("recording FIFO must fail");
        assert!(replay_err.to_string().contains("not a regular file"), "{replay_err}");

        let cmd_dir = dir.path().join("commands");
        fs::create_dir_all(&cmd_dir).expect("commands dir");
        let cmd_fifo = cmd_dir.join("hang.md");
        if std::process::Command::new("mkfifo")
            .arg(&cmd_fifo)
            .status()
            .is_ok_and(|status| status.success() && cmd_fifo.exists())
        {
            let mut registry = crate::commands::Registry::new(cmd_dir);
            registry.load();
            let cmd_warnings = registry.take_warnings();
            assert!(
                cmd_warnings.iter().any(|w| w.contains("not a regular file")),
                "{cmd_warnings:?}"
            );
        }

        let watcher = crate::keys::load::Loader::at(fifo.clone());
        assert!(
            watcher.warnings().iter().any(|w| w.contains("not a regular file")),
            "{:?}",
            watcher.warnings()
        );

        let sources = crate::settings::layers::Sources {
            global: fifo.clone(),
            project: None,
            configs: Vec::new(),
        };
        let mut layers = crate::settings::layers::LayerSet::new(&sources);
        let mut warnings = Vec::new();
        layers.refresh(&mut warnings);
        assert!(
            warnings.iter().any(|w| w.contains("not a regular file")),
            "{warnings:?}"
        );

        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).expect("git dir");
        let head_fifo = repo.join(".git/HEAD");
        if std::process::Command::new("mkfifo")
            .arg(&head_fifo)
            .status()
            .is_ok_and(|status| status.success() && head_fifo.exists())
        {
            assert_eq!(crate::statusline::git_branch(repo.to_str()), None);
        }

        let themes_dir = dir.path().join("themes");
        fs::create_dir_all(&themes_dir).expect("themes dir");
        let theme_fifo = themes_dir.join("custom.json");
        if std::process::Command::new("mkfifo")
            .arg(&theme_fifo)
            .status()
            .is_ok_and(|status| status.success() && theme_fifo.exists())
        {
            let mut manager = crate::theme::load::ThemeLoader::in_dir(themes_dir);
            let theme_warnings = manager.apply_choice("custom", None);
            assert!(
                theme_warnings.iter().any(|w| w.contains("not a regular file")),
                "{theme_warnings:?}"
            );
        }

        let mut notes = crate::notes::NoteStore::at(fifo.clone());
        let note_warnings = notes.ensure_loaded();
        assert!(
            note_warnings.iter().any(|w| w.contains("not a regular file")),
            "{note_warnings:?}"
        );

        let mut pins = crate::session_pins::PinStore::at(fifo, "scope");
        let pin_warnings = pins.ensure_loaded();
        assert!(
            pin_warnings.iter().any(|w| w.contains("not a regular file")),
            "{pin_warnings:?}"
        );
    }
}
