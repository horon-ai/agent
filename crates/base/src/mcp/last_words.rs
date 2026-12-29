//! What a stdio server wrote to its stderr before it went away.
//!
//! A server that cannot start, or that ends in the middle of a call, gives its
//! reason there and nowhere else.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::ChildStderr;
use tokio::sync::watch;

/// How much of the line is repeated in an error.
const MAX_LAST_WORDS: usize = 500;
/// Maximum bytes buffered from a single stderr line before discarding the tail.
const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;
/// How long to wait for the stderr of a server that already exited.
const STDERR_DRAIN: Duration = Duration::from_millis(500);

/// The line of a server's stderr that says most about its end.
#[derive(Clone)]
pub(super) struct LastWords {
    line: Arc<Mutex<String>>,
    /// Closed once stderr is read to its end.
    open: watch::Receiver<()>,
}

impl LastWords {
    /// Log every line of `stderr` and keep the one to repeat.
    pub(super) fn listen(server: String, stderr: ChildStderr) -> Self {
        let line = Arc::new(Mutex::new(String::new()));
        let heard = Arc::clone(&line);
        let (reading, open) = watch::channel(());
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                let read = tokio::select! {
                    _ = reading.closed() => break,
                    res = read_bounded_line(&mut reader, &mut buf, MAX_STDERR_LINE_BYTES) => res,
                };
                match read {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let clean = sanitize_stderr_line(&String::from_utf8_lossy(&buf));
                        if clean.trim().is_empty() {
                            continue;
                        }
                        crate::logging::warn(&format!("MCP [{server}] stderr: {}", clean.trim()));
                        let mut held = heard.lock().unwrap_or_else(PoisonError::into_inner);
                        if says_more(&clean, &held) {
                            *held = horon_agent_core::util::truncate_str(clean.trim(), MAX_LAST_WORDS).to_string();
                        }
                    }
                }
            }
            drop(reading);
        });
        Self { line, open }
    }

    /// `message` with the last words of a server that has exited. Its exit
    /// closes stderr, so the reader is about to be done.
    pub(super) async fn append_to(&self, message: String, exited: bool) -> String {
        let mut open = self.open.clone();
        if exited && tokio::time::timeout(STDERR_DRAIN, open.changed()).await.is_err() {
            crate::logging::debug("MCP: the stderr of a server that exited is still open");
        }
        let said = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        if said.is_empty() {
            message
        } else {
            format!("{message}; it last wrote: {said}")
        }
    }
}

/// Read at most `max_bytes` of a `\n`-terminated line into `buf`, discarding
/// any excess bytes up to the next `\n` so an unbounded line cannot cause OOM.
async fn read_bounded_line(
    reader: &mut BufReader<ChildStderr>,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(total);
        }
        let newline = chunk.iter().position(|&b| b == b'\n');
        let consume = newline.map_or(chunk.len(), |pos| pos + 1);
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining > 0 {
            let take = consume.min(remaining);
            buf.extend_from_slice(&chunk[..take]);
        }
        reader.consume(consume);
        total = total.saturating_add(consume);
        if newline.is_some() {
            return Ok(total);
        }
    }
}

/// Keep the final carriage-return segment, strip ANSI and C0 control bytes
/// (preserving leading spaces/tabs for stack-frame indentation), and redact secrets.
fn sanitize_stderr_line(raw: &str) -> String {
    let trimmed_nl = raw.trim_end_matches(['\n', '\r']);
    let latest_segment = trimmed_nl
        .rsplit('\r')
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or(trimmed_nl);
    let no_ansi = crate::message::strip_ansi_escape_sequences(latest_segment);
    let cleaned: String = no_ansi.chars().filter(|c| *c == '\t' || !c.is_control()).collect();
    crate::message::redact_secrets(&cleaned)
}

/// Whether `line` says more about the end of a server than the line `held`.
///
/// The last line wins, except for what Node.js and npm write after the reason:
/// the stack and the fields of an error, a version, and where the log is.
fn says_more(line: &str, held: &str) -> bool {
    const NPM_CLOSING: [&str; 3] = [
        "A complete log of this run can be found in",
        "Note that you can also install from a",
        "tarball, folder, http url, or git",
    ];
    let text = line.trim();
    if !held.is_empty() && (text == "}" || text.starts_with("Node.js v")) {
        return false;
    }
    if held.contains("npm ") {
        let npm_boilerplate = NPM_CLOSING.iter().any(|closing| text.contains(closing))
            || text == "npm error 404"
            || text == "npm ERR! 404"
            || text.contains("/_logs/")
            || text.contains("\\_logs\\")
            || text.ends_with("-debug-0.log")
            || text.ends_with("-debug.log");
        if npm_boilerplate {
            return false;
        }
    }
    let detail = line.starts_with([' ', '\t']);
    !(detail && held.contains("Error"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(stderr: &str) -> String {
        stderr
            .split('\n')
            .map(sanitize_stderr_line)
            .filter(|line| !line.trim().is_empty())
            .fold(String::new(), |held, line| {
                if says_more(&line, &held) {
                    line.trim().to_string()
                } else {
                    held
                }
            })
    }

    #[test]
    fn the_reason_outlives_what_a_runtime_writes_after_it() {
        let node = "node:internal/modules/cjs/loader:1386\n  throw err;\n  ^\n\nError: Cannot find module '/x.js'\n    \
                    at node:internal/main:36:49 {\n  code: 'MODULE_NOT_FOUND',\n  requireStack: []\n}\n\nNode.js v22.24.0\n";
        assert_eq!(kept(node), "Error: Cannot find module '/x.js'");
        let non_error_throw = "missing token\n}\nNode.js v22.24.0\n";
        assert_eq!(kept(non_error_throw), "missing token");
        let npm = "npm error code E404\nnpm error 404\nnpm error 404  'nope@*' is not in this registry.\nnpm error 404\n\
                   npm error 404 Note that you can also install from a\nnpm error 404 tarball, folder, http url, or git url.\n\
                   npm error A complete log of this run can be found in: /root/.npm/_logs/debug-0.log\n";
        assert_eq!(kept(npm), "npm error 404  'nope@*' is not in this registry.");
        let npm_v9 = "npm ERR! code E404\nnpm ERR! 404\nnpm ERR! 404  'nope@*' is not in this registry.\nnpm ERR! 404\n\
                          npm ERR! A complete log of this run can be found in:\nnpm ERR!     /root/.npm/_logs/2026-debug-0.log\n";
        assert_eq!(kept(npm_v9), "npm ERR! 404  'nope@*' is not in this registry.");
        let python = "Traceback (most recent call last):\n  File \"s.py\", line 1, in <module>\n    import nope\n\
                      ModuleNotFoundError: No module named 'nope'\n";
        assert_eq!(kept(python), "ModuleNotFoundError: No module named 'nope'");
        assert_eq!(kept("Error: old one\nlistening on 3000\n"), "listening on 3000");

        // Carriage-return spinners keep only the final segment and strip control bytes.
        assert_eq!(kept("  spinner...\rError: auth failed\x07\n"), "Error: auth failed");
        // Credentials on stderr are redacted before logging or echoing in tool errors.
        let secret = format!("ghp_{}", "a1B2c3".repeat(6));
        let sanitized = sanitize_stderr_line(&format!("auth failed for {secret}\n"));
        assert!(!sanitized.contains(&secret), "{sanitized}");
        assert!(sanitized.contains("[REDACTED_SECRET]"), "{sanitized}");
    }
}
