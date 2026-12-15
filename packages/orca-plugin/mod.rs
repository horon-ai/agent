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

#[cfg(test)]
mod tests {
    use super::is_pane;
    use crate::progress::{Environment, Kind, Options, Signal, Signals};

    #[test]
    fn only_a_nonblank_marker_on_a_capable_terminal_counts() {
        let detect = |term: &str, pane: Option<&str>| {
            is_pane(|name| match name {
                "TERM" => Some(term.to_string()),
                "TERM_PROGRAM" => Some("Orca".to_string()),
                "ORCA_PANE_KEY" => pane.map(str::to_string),
                _ => None,
            })
        };
        assert!(detect("xterm-256color", Some("pane-fixture")));
        assert!(!detect("xterm-256color", None));
        assert!(!detect("xterm-256color", Some("  ")));
        assert!(!detect("dumb", Some("pane-fixture")));
    }

    #[test]
    fn reports_only_status_and_clears_on_opt_out_or_exit() -> std::io::Result<()> {
        let caps = Environment {
            orca_pane: true,
            ..Environment::default()
        }
        .capabilities();
        let enabled = Options {
            progress: true,
            program_status: true,
        };
        assert!(caps.program_status);
        assert!(!caps.progress);
        let mut writer = Signals::with(caps, Vec::new(), true);
        for signal in [
            Signal::idle(),
            Signal::working(Some(40)),
            Signal::blocked(Kind::Question),
            Signal::blocked(Kind::Question),
            Signal::done(),
        ] {
            writer.sync(signal, enabled)?;
        }
        writer.sync(Signal::working(None), Options::default())?;
        writer.sync(Signal::error(), enabled)?;
        writer.clear()?;
        assert_eq!(
            writer.written(),
            concat!(
                "\x1b]7501;state=idle:app=horon\x07",
                "\x1b]7501;state=working:progress=40:app=horon\x07",
                "\x1b]7501;state=blocked:kind=question:app=horon\x07",
                "\x1b]7501;state=done:app=horon\x07",
                "\x1b]7501;state=clear\x07",
                "\x1b]7501;state=error:app=horon\x07",
                "\x1b]7501;state=clear\x07",
            )
            .as_bytes()
        );

        let mut redirected = Signals::with(caps, Vec::new(), false);
        redirected.sync(Signal::working(None), enabled)?;
        redirected.clear()?;
        assert!(redirected.written().is_empty());
        Ok(())
    }
}
