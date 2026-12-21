//! Disambiguated key reports: on while the interface runs, off on every way out.
//!
//! A terminal in its default mode sends Shift-Enter as the same byte as Enter,
//! so the `shift+enter` newline binding never fires and the draft is sent
//! instead. Terminals that speak the kitty keyboard protocol (kitty, Ghostty,
//! WezTerm, foot, iTerm2 with the protocol on, recent Alacritty) report a
//! modified Enter as its own sequence once asked to disambiguate, which is the
//! only flag the client pushes: it changes nothing about unmodified keys, and
//! it asks for no release events.
//!
//! The flag is pushed without asking first whether the terminal speaks the
//! protocol. The question has to be read back from the keyboard, so a terminal
//! that never answers held the first frame for two seconds, and one behind a
//! slow link held it for a round trip. A terminal that does not know the
//! sequence ignores it, as it ignores any private control sequence, and keeps
//! its default reports, where `alt+enter` and `ctrl+j` remain the newline keys.
//! The terminals known to print such a sequence instead are never sent it (see
//! [`accepts`]). Like bracketed paste, the pushed flag outlives the process, so
//! it is popped on the normal exit, on the error path, from the panic hook and
//! from the signal path.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
use crossterm::execute;

/// Whether a terminal of this `TERM` may be sent the request.
///
/// A dumb terminal shows control sequences as text, and the Linux console of
/// older kernels ends `CSI >` at the `>` and prints the rest. Neither can report
/// a modified Enter, so leaving them alone costs nothing. A terminal without a
/// name is treated the same way.
fn accepts(term: Option<&std::ffi::OsStr>) -> bool {
    term.is_some_and(|term| !term.is_empty() && term != "dumb" && term != "linux")
}

/// Whether the client pushed a flag set the terminal still holds.
static PUSHED: AtomicBool = AtomicBool::new(false);

/// Ask the terminal to report modified keys unambiguously.
///
/// Writes the request and returns: nothing is read back, so the first frame
/// never waits for the terminal.
pub fn enable() -> std::io::Result<()> {
    if PUSHED.load(Ordering::Acquire) || !accepts(std::env::var_os("TERM").as_deref()) {
        return Ok(());
    }
    let mut output = std::io::stdout();
    match execute!(
        output,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
    .and_then(|()| output.flush())
    {
        Ok(()) => {
            PUSHED.store(true, Ordering::Release);
            Ok(())
        }
        // The Windows console API has no such mode. That is a terminal without
        // the protocol, not a failure to report.
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => Ok(()),
        Err(error) => Err(error),
    }
}

/// Pop the flag set [`enable`] pushed, and say whether the terminal took the
/// sequence; a client that pushed nothing has nothing to pop.
///
/// Best effort by design, like the paste mode: it runs on the failure, panic
/// and signal paths, where the terminal may already be gone.
pub fn disable() -> bool {
    if !PUSHED.swap(false, Ordering::AcqRel) {
        return true;
    }
    let mut output = std::io::stdout();
    let written = execute!(output, PopKeyboardEnhancementFlags).is_ok();
    written && output.flush().is_ok()
}

/// Pop the flag before a panic unwinds, then let the installed hook run.
///
/// Installed after `try_init`, so the hook it chains is the one that restores
/// the alternate screen.
pub fn guard_panics() {
    let restoring = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        disable();
        restoring(info);
    }));
}
