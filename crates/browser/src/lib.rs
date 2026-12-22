//! A small Chrome DevTools Protocol client.
//!
//! The `browser` tool drives one browser per session: it opens pages, reads
//! them as text, presses, types and takes pictures. This crate starts a browser
//! of the Chromium family that is installed, with a profile of its own that it
//! deletes afterwards, and speaks the protocol to it. It installs nothing.

mod find;
mod keys;
mod session;
mod wire;

pub use find::find;
pub use session::{Browser, Message, Outline, Scroll};
