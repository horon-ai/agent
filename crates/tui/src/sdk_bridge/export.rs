//! `/export`: write the attached session's transcript as a standalone HTML
//! report.
//!
//! The document comes from the harness (`export_session_html`), so the report
//! is the redacted projection the Markdown export renders rather than the rows
//! this client drew. The destination is the path the reader typed, with a leading
//! `~/` already resolved; a relative one resolves against the directory the
//! client runs in.
//!
//! A file that already exists is refused. A report is written once and the
//! reader named the file by hand, so replacing one without being asked would
//! discard the only copy they may have kept.

use std::io::Write;
use std::path::Path;

use horon_agent_sdk::{Error, ErrorKind, HoronAgentClient};

/// Render the session and write the report at `path`.
pub(super) fn run(client: &HoronAgentClient, session_id: &str, path: &str) -> Result<String, Error> {
    let html = client.export_session_html(session_id)?;
    write(&html, path)?;
    Ok(path.to_string())
}

/// Write one already-rendered report, atomically refusing any existing entry
/// (regular file, symlink, directory, or FIFO).
pub(super) fn write(html: &str, path: &str) -> Result<(), Error> {
    let destination = Path::new(path);
    if destination.symlink_metadata().is_ok() {
        return Err(Error::new(
            ErrorKind::InvalidOption,
            format!("{path} already exists; name a file that does not"),
        ));
    }
    if let Some(parent) = destination.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::new(
                ErrorKind::Transport,
                format!("could not create {}: {error}", parent.display()),
            )
        })?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                Error::new(
                    ErrorKind::InvalidOption,
                    format!("{path} already exists; name a file that does not"),
                )
            } else {
                Error::new(ErrorKind::Transport, format!("could not write {path}: {error}"))
            }
        })?;
    file.write_all(html.as_bytes())
        .map_err(|error| Error::new(ErrorKind::Transport, format!("could not write {path}: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_creates_fresh_report_and_refuses_existing_path_or_fifo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fresh = dir.path().join("report.html");
        write("<h1>안녕</h1>", fresh.to_str().expect("utf8")).expect("fresh export succeeds");
        assert_eq!(std::fs::read_to_string(&fresh).expect("read"), "<h1>안녕</h1>");

        let err =
            write("<h1>overwrite</h1>", fresh.to_str().expect("utf8")).expect_err("existing path must be refused");
        assert!(err.message.contains("already exists"), "{}", err.message);

        let fifo = dir.path().join("blocked.fifo");
        if std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success() && fifo.exists())
        {
            let err = write("<h1>fifo</h1>", fifo.to_str().expect("utf8"))
                .expect_err("existing FIFO must be refused without blocking");
            assert!(err.message.contains("already exists"), "{}", err.message);
        }
    }
}
