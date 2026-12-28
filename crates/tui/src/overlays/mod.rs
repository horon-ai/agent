//! Modal screens drawn over the transcript.
//!
//! Each overlay is a self-contained state machine: it consumes keystrokes and
//! returns what the caller should do, so the app state stays synchronous and a
//! test can drive the screen without a terminal.

mod frame;
pub mod info;
pub mod picker;
pub(crate) mod picker_draw;
pub mod settings;
pub mod side;
