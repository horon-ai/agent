//! The one way a file tool replaces a file's content on disk.
//!
//! `fs::write` empties the file before it writes, so a full disk leaves the
//! user with neither the old text nor the new one, and a watcher can read an
//! empty file. Here the new bytes go over the old ones, the length is cut last,
//! and a write that fails puts the old bytes back.

use super::undo::PendingFile;
use anyhow::{Result, anyhow};
use horon_agent_edit_safety::FileContent;
use std::fs::{File, OpenOptions};
use std::io::{self, Seek as _, Write as _};
use std::path::Path;

/// Name the file a text tool could not read, and the way on when its bytes are
/// in another encoding.
pub(super) fn unreadable_text(requested: &str, error: &std::io::Error) -> anyhow::Error {
    if error.kind() == std::io::ErrorKind::InvalidData {
        anyhow::anyhow!(
            "{requested} is not UTF-8 text. Look at its bytes with `od -c` in `bash`, or convert it first, for example `iconv -f <its encoding> -t UTF-8`."
        )
    } else {
        anyhow::anyhow!("cannot read {requested}: {error}")
    }
}

/// `inserted` with the line endings of the file it goes into.
///
/// A model writes `\n` also where the file ends every line with `\r\n`, and the
/// edit would leave a file that mixes the two. A file that already mixes them
/// takes the text as written.
pub(super) fn in_line_endings_of<'a>(file: &str, inserted: &'a str) -> std::borrow::Cow<'a, str> {
    if !inserted.contains('\n') || inserted.contains('\r') {
        return inserted.into();
    }
    let line_ends = file.matches('\n').count();
    if line_ends > 0 && file.matches("\r\n").count() == line_ends {
        inserted.replace('\n', "\r\n").into()
    } else {
        inserted.into()
    }
}

/// A UTF-8 byte order mark. `read` shows a file without it, so an edit matches
/// the text after it and puts it back.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// `text` as its byte order mark, empty when it has none, and the text after it.
pub(super) fn split_byte_order_mark(text: &str) -> (&str, &str) {
    let mark = if text.starts_with(BYTE_ORDER_MARK) {
        BYTE_ORDER_MARK.len_utf8()
    } else {
        0
    };
    text.split_at(mark)
}

/// Replace the content of `path`, creating the file and its folders if needed.
///
/// `before` is what the caller read from the disk under the file's lock; `None`
/// reads it here. Returns what changed, ready for the undo journal.
///
/// # Errors
/// The message says whether the old content is still in place.
pub(crate) async fn replace(path: &Path, content: &[u8], before: Option<FileContent>) -> Result<PendingFile> {
    let target = path.to_path_buf();
    let after = content.to_vec();
    let work = tokio::task::spawn_blocking(move || {
        let before = before.unwrap_or_else(|| read(&target));
        put(&target, &after, &before)?;
        Ok(PendingFile {
            path: target,
            before,
            after: FileContent::Bytes(after),
        })
    });
    work.await
        .map_err(|error| anyhow!("writing {} did not finish: {error}", path.display()))?
}

/// Read raw bytes only when `path` resolves to a regular file so named pipes
/// (FIFOs), sockets, and device nodes fail immediately instead of blocking.
pub(crate) async fn read_regular_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let meta = tokio::fs::metadata(path).await?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    tokio::fs::read(path).await
}

/// Read UTF-8 text only when `path` resolves to a regular file so named pipes
/// (FIFOs), sockets, and device nodes fail immediately instead of blocking.
pub(crate) async fn read_regular_text(path: &Path) -> io::Result<String> {
    let meta = tokio::fs::metadata(path).await?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    tokio::fs::read_to_string(path).await
}

/// The content of `path` as the undo journal records it, plus whether `path`
/// itself is a symbolic link.
pub(crate) fn read_with_symlink(path: &Path) -> (FileContent, bool) {
    let lmeta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return (FileContent::Absent, false),
        Err(error) => {
            return (
                FileContent::Unreadable {
                    reason: error.to_string(),
                },
                false,
            );
        }
    };
    let is_symlink = lmeta.file_type().is_symlink();
    if is_symlink {
        match std::fs::metadata(path) {
            Ok(meta) if !meta.is_file() => {
                return (
                    FileContent::Unreadable {
                        reason: "not a regular file".to_string(),
                    },
                    true,
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return (
                    FileContent::Unreadable {
                        reason: "dangling symbolic link".to_string(),
                    },
                    true,
                );
            }
            Err(error) => {
                return (
                    FileContent::Unreadable {
                        reason: error.to_string(),
                    },
                    true,
                );
            }
            Ok(_) => {}
        }
    } else if !lmeta.is_file() {
        return (
            FileContent::Unreadable {
                reason: "not a regular file".to_string(),
            },
            false,
        );
    }
    let content = match std::fs::read(path) {
        Ok(bytes) => FileContent::Bytes(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => FileContent::Absent,
        Err(error) => FileContent::Unreadable {
            reason: error.to_string(),
        },
    };
    (content, is_symlink)
}

/// The content of `path` as the undo journal records it.
pub(crate) fn read(path: &Path) -> FileContent {
    read_with_symlink(path).0
}

pub(crate) fn put_sync(path: &Path, content: &[u8], before: &FileContent) -> Result<()> {
    put(path, content, before)
}

fn put(path: &Path, content: &[u8], before: &FileContent) -> Result<()> {
    let (mut file, created_new) = open(path, matches!(before, FileContent::Absent))
        .map_err(|error| anyhow!("cannot write {}: {error}", path.display()))?;
    let Err(error) = overwrite(&mut file, content, created_new) else {
        return Ok(());
    };
    let put_back = match before {
        FileContent::Bytes(old) => file.rewind().and_then(|()| overwrite(&mut file, old, false)),
        FileContent::Absent => {
            drop(file);
            std::fs::remove_file(path)
        }
        FileContent::Unreadable { reason } => Err(io::Error::other(reason.clone())),
    };
    Err(match put_back {
        Ok(()) => anyhow!(
            "cannot write {}: {error}. The file is as it was before this call.",
            path.display()
        ),
        Err(lost) => anyhow!(
            "cannot write {}: {error}. Its old content could not be put back: {lost}",
            path.display()
        ),
    })
}

fn open(path: &Path, expect_absent: bool) -> io::Result<(File, bool)> {
    if expect_absent {
        let mut create_new = OpenOptions::new();
        create_new.write(true).create_new(true);
        match create_new.open(path) {
            Ok(file) => return Ok((file, true)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(folder) = path.parent() {
                    std::fs::create_dir_all(folder)?;
                    match create_new.open(path) {
                        Ok(file) => return Ok((file, true)),
                        Err(retry) if retry.kind() != io::ErrorKind::AlreadyExists => return Err(retry),
                        Err(_) => {}
                    }
                } else {
                    return Err(error);
                }
            }
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            Err(_) => {}
        }
    }
    match std::fs::symlink_metadata(path) {
        Ok(lmeta) if lmeta.file_type().is_symlink() => match std::fs::metadata(path) {
            Ok(meta) if !meta.is_file() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a regular file", path.display()),
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is a dangling symbolic link", path.display()),
                ));
            }
            Ok(_) | Err(_) => {}
        },
        Ok(lmeta) if !lmeta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", path.display()),
            ));
        }
        Ok(_) | Err(_) => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let opened = options.open(path);
    if let Err(error) = &opened
        && error.kind() == io::ErrorKind::NotFound
        && let Some(folder) = path.parent()
    {
        std::fs::create_dir_all(folder)?;
        return Ok((options.open(path)?, false));
    }
    Ok((opened?, false))
}

fn overwrite(file: &mut File, content: &[u8], created_new: bool) -> io::Result<()> {
    file.write_all(content)?;
    if created_new {
        return Ok(());
    }
    let held = file.metadata()?;
    let length = content.len() as u64;
    // A device or a pipe has no length to cut.
    if held.is_file() && held.len() != length {
        file.set_len(length)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "file_write_tests.rs"]
mod tests;
