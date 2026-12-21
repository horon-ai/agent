//! The caret's shape: a bar where keys type, a block where they command.
//!
//! The shape outlives the process like the paste mode does, so every way out
//! gives the terminal its own back. A client without Vim keys writes nothing.

use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

use crossterm::cursor::SetCursorStyle;

const OWN: u8 = 0;
const BAR: u8 = 1;
const BLOCK: u8 = 2;

/// The shape the terminal holds.
static SHOWN: AtomicU8 = AtomicU8::new(OWN);

/// Give the caret the shape for this frame, when it is another one.
/// `block` is [`super::Vim::block_caret`].
pub(crate) fn show(output: &mut impl Write, block: Option<bool>) -> std::io::Result<()> {
    if let Some((shape, style)) = change(SHOWN.load(Ordering::Acquire), block) {
        crossterm::queue!(output, style)?;
        SHOWN.store(shape, Ordering::Release);
    }
    Ok(())
}

/// The shape to write over the `shown` one, or `None` when it is right already.
fn change(shown: u8, block: Option<bool>) -> Option<(u8, SetCursorStyle)> {
    let (shape, style) = match block {
        None => (OWN, SetCursorStyle::DefaultUserShape),
        Some(false) => (BAR, SetCursorStyle::SteadyBar),
        Some(true) => (BLOCK, SetCursorStyle::SteadyBlock),
    };
    (shape != shown).then_some((shape, style))
}

/// Give the terminal its own shape back. Best effort, because it runs on the
/// paths where the terminal may already be gone.
pub(crate) fn reset() {
    if SHOWN.swap(OWN, Ordering::AcqRel) != OWN {
        let mut output = std::io::stdout();
        let _gone = crossterm::execute!(output, SetCursorStyle::DefaultUserShape);
    }
}

/// Reset before a panic unwinds, then let the installed hook run.
pub(crate) fn guard_panics() {
    let restoring = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        reset();
        restoring(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_another_shape_is_written_and_a_plain_editor_writes_none() {
        let written = |shown, block| change(shown, block).map(|(_, style)| style.to_string());
        assert_eq!(written(OWN, None), None);
        assert_eq!(written(OWN, Some(true)).as_deref(), Some("\u{1b}[2 q"));
        assert_eq!(written(BLOCK, Some(true)), None);
        assert_eq!(written(BLOCK, Some(false)).as_deref(), Some("\u{1b}[6 q"));
        assert_eq!(written(BAR, None).as_deref(), Some("\u{1b}[0 q"));
    }
}
