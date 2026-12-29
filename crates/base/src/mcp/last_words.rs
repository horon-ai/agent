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
            let _reading = reading;
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let lossy = String::from_utf8_lossy(&buf);
                        let clean = crate::message::strip_ansi_escape_sequences(lossy.trim_end());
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
    if held.contains("npm ") && (NPM_CLOSING.iter().any(|closing| text.contains(closing)) || text == "npm error 404") {
        return false;
    }
    let detail = line.starts_with([' ', '\t']) || text == "}" || text.starts_with("Node.js v");
    !(detail && held.contains("Error"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(stderr: &str) -> &str {
        let lines = stderr.lines().filter(|line| !line.trim().is_empty());
        lines.fold("", |held, line| if says_more(line, held) { line.trim() } else { held })
    }

    #[test]
    fn the_reason_outlives_what_a_runtime_writes_after_it() {
        let node = "node:internal/modules/cjs/loader:1386\n  throw err;\n  ^\n\nError: Cannot find module '/x.js'\n    \
                    at node:internal/main:36:49 {\n  code: 'MODULE_NOT_FOUND',\n  requireStack: []\n}\n\nNode.js v22.24.0\n";
        assert_eq!(kept(node), "Error: Cannot find module '/x.js'");
        let npm = "npm error code E404\nnpm error 404\nnpm error 404  'nope@*' is not in this registry.\nnpm error 404\n\
                   npm error 404 Note that you can also install from a\nnpm error 404 tarball, folder, http url, or git url.\n\
                   npm error A complete log of this run can be found in: /root/.npm/_logs/debug-0.log\n";
        assert_eq!(kept(npm), "npm error 404  'nope@*' is not in this registry.");
        let python = "Traceback (most recent call last):\n  File \"s.py\", line 1, in <module>\n    import nope\n\
                      ModuleNotFoundError: No module named 'nope'\n";
        assert_eq!(kept(python), "ModuleNotFoundError: No module named 'nope'");
        assert_eq!(kept("Error: old one\nlistening on 3000\n"), "listening on 3000");
    }
}
