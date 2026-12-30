//! Detached piped child fast path stub for Windows.
//!
//! Windows spawns `cmd.exe` directly through `tokio::process::Command`, so this
//! fast path returns `Ok(None)`.

use std::io;
use std::process::{Command, ExitStatus};

/// Placeholder async reader type when the detached fast path is unused.
pub type PipeReader = tokio::io::Empty;

/// Placeholder async writer type when the detached fast path is unused.
pub type PipeWriter = tokio::io::Sink;

/// Placeholder handle returned only on platforms implementing the fast path.
pub struct DetachedPipedChild {
    pub stdin: Option<PipeWriter>,
    pub stdout: Option<PipeReader>,
    pub stderr: Option<PipeReader>,
}

impl DetachedPipedChild {
    pub fn id(&self) -> u32 {
        0
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "detached posix_spawn fast path is not used on Windows",
        ))
    }
}

/// Returns `Ok(None)` so callers fall back to `tokio::process::Command`.
pub fn spawn_detached_piped(_cmd: &Command, _stdin_piped: bool) -> io::Result<Option<DetachedPipedChild>> {
    Ok(None)
}
