//! Native Orca terminal detection. The TUI writes its existing OSC 7501
//! reports directly to the PTY; the optional command-palette worker is not
//! needed. No files, credentials, or Orca APIs are involved.

/// Orca stamps this marker for the actual pane, including supported WSL
/// guests. Treat the value as a capability hint only; never retain or send it.
/// See Orca's `stampPtySpawnPaneEnv` in
/// `src/main/ipc/pty/host-env/spawn-pane-env.ts`.
pub(crate) fn is_pane(env: impl Fn(&str) -> Option<String>) -> bool {
    env("TERM").as_deref() != Some("dumb") && env("ORCA_PANE_KEY").is_some_and(|key| !key.trim().is_empty())
}
