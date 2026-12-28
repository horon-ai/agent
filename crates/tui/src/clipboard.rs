//! The terminal's clipboard, reached by the OSC 52 escape.
//!
//! A terminal client cannot call a clipboard API: the clipboard belongs to the
//! terminal emulator, and the one channel into it is an escape sequence. So the
//! client writes `ESC ] 52 ; c ; <base64> BEL` to its own standard output, and
//! the terminal that recognised the sequence puts the decoded text on its
//! clipboard. A terminal that does not recognise it ignores the sequence, which
//! is why copying is only ever an addition: the text is on screen either way and
//! the terminal's own selection still works.
//!
//! Two properties make the sequence safe to write into a live terminal:
//!
//! * the payload is base64 and nothing else, so no byte of the copied text can
//!   appear in the sequence as a control character. A model's answer holding an
//!   `ESC` is copied as the bytes `\`, `x`, `1`, `b` are to a shell, not as an
//!   escape the terminal would act on;
//! * the whole sequence is one write, capped at [`MAX_BYTES`] of text, so a
//!   half-written sequence cannot leave the terminal in a state where the next
//!   keystroke is read as part of it.
//!
//! Control characters in the copied text are dropped rather than encoded: a
//! clipboard carrying an `ESC` pastes that `ESC` into the next program, and the
//! user asked to copy text, not for the terminal's parser to be driven. Newlines
//! and tabs survive, because a multi-line draft is text.
//!
//! Remote terminals and multiplexers are the reason [`support`] exists. `tmux`
//! and `screen` only pass OSC 52 through when configured for it, and a terminal
//! reached over `ssh` may drop the sequence too, so the client asks only where
//! the terminal has declared it can take it and otherwise says so and leaves the
//! text on screen. `HORON_TUI_OSC52=0` turns the emission off entirely, and
//! `HORON_TUI_OSC52=1` sends it regardless of that gate for the one case the
//! environment cannot show: a multiplexer or a session that was configured to
//! forward it.

use std::io::{self, Write};

/// The most text one sequence may carry, in bytes of UTF-8.
///
/// Well under the smallest payload a common terminal accepts (xterm's
/// `maxStringLength` sits in the thousands, kitty's default clipboard limit is
/// far above this) and small enough that the sequence fits one terminal buffer.
pub const MAX_BYTES: usize = 8 * 1024;

/// The environment variable that turns copying through the terminal off.
pub const ENV: &str = "HORON_TUI_OSC52";

/// The start of the sequence: OSC 52, the `c` (clipboard) selection.
const OPEN: &str = "\x1b]52;c;";

/// The end of the sequence, BEL.
const CLOSE: char = '\u{7}';

/// Why the terminal will not be asked to take the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The user turned the emission off.
    Disabled,
    /// The terminal, or the multiplexer in front of it, does not take OSC 52.
    Unsupported(&'static str),
}

impl Refusal {
    /// One sentence naming the reason, for the line the transcript keeps.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Disabled => "copying through the terminal is off (HORON_TUI_OSC52)",
            Self::Unsupported(reason) => reason,
        }
    }
}

/// Whether this terminal can be asked to hold the text.
///
/// The answer comes from the environment rather than from a terminal query,
/// because a query needs a reply on the input stream that would then have to be
/// told apart from the user's keys. A terminal that is not named here is treated
/// as unable: writing the sequence to it is harmless, but promising a copy that
/// never arrives is not, so an unlisted terminal gets the sentence and the
/// selectable text instead. `HORON_TUI_OSC52=1` is the way past that, for the
/// one case this module cannot see: a multiplexer that was configured to
/// forward the sequence, or a terminal reached through `ssh` that passes it on.
pub fn support(env: impl Fn(&str) -> Option<String>) -> Result<(), Refusal> {
    match env(ENV) {
        Some(value) if is_off(&value) => return Err(Refusal::Disabled),
        // The user knows something about their terminal this gate cannot read.
        Some(value) if is_on(&value) => return Ok(()),
        _ => {}
    }
    // A multiplexer owns the screen in front of the terminal and only forwards
    // OSC 52 when it was told to, so the program behind it says nothing about
    // whether the sequence arrives.
    if env("TMUX").is_some_and(|value| !value.is_empty()) {
        return Err(Refusal::Unsupported(
            "tmux passes a copy on only with `set -g set-clipboard on`; with that, start with HORON_TUI_OSC52=1",
        ));
    }
    if env("STY").is_some_and(|value| !value.is_empty()) {
        return Err(Refusal::Unsupported("screen forwards no OSC 52"));
    }
    let program = variable(&env, "TERM_PROGRAM").to_ascii_lowercase();
    if !program.is_empty() {
        return match program.as_str() {
            "iterm.app" | "wezterm" | "vscode" | "ghostty" | "kitty" | "alacritty" | "rio" => Ok(()),
            _ => Err(Refusal::Unsupported("this terminal has not declared OSC 52 support")),
        };
    }
    // `TERM_PROGRAM` is a macOS convention; other terminals declare themselves
    // in `TERM` alone.
    let term = variable(&env, "TERM").to_ascii_lowercase();
    const DECLARING: &[&str] = &[
        "xterm-kitty",
        "xterm-ghostty",
        "alacritty",
        "wezterm",
        "foot",
        "contour",
        "rio",
    ];
    if DECLARING.iter().any(|name| term.starts_with(name)) {
        return Ok(());
    }
    Err(Refusal::Unsupported("this terminal has not declared OSC 52 support"))
}

/// One variable's value, or an empty string when it is not set.
///
/// A terminal sets only some of the names this module reads, so an unset one is
/// the ordinary case rather than a failure to report.
fn variable(env: &impl Fn(&str) -> Option<String>, name: &str) -> String {
    let mut value = String::new();
    if let Some(configured) = env(name) {
        value = configured;
    }
    value
}

/// The environment the running client reads the terminal's declarations from.
///
/// A variable that is not set is the ordinary case here: most terminals set two
/// or three of the names [`support`] reads, and an absent one means "did not
/// declare", not "could not be read". A value that is not UTF-8 is read through
/// `OsString::to_string_lossy`, because no terminal name this gate matches
/// contains a byte that would need replacing.
pub fn environment() -> impl Fn(&str) -> Option<String> {
    |name| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// Whether an environment value asks for the emission to stop.
///
/// Only an explicit no counts: a value the client does not understand keeps the
/// default, so a typo in a shell profile does not silently disable the feature.
fn is_off(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no")
}

/// Whether an environment value asks for the emission regardless of the gate.
///
/// Only an explicit yes counts, for the same reason as [`is_off`]: a typo must
/// not change what the client does with the clipboard.
fn is_on(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes")
}

/// One copy's text after the limits are applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The text the sequence carries: control characters removed, cut to
    /// [`MAX_BYTES`].
    pub text: String,
    /// Bytes of the text before anything was removed.
    pub total: usize,
    /// Control characters left out, newlines and tabs excluded.
    pub dropped: usize,
    /// Whether the cut left part of the text behind.
    pub truncated: bool,
}

/// Remove what a clipboard must not carry and cut the text to the cap.
pub fn prepare(text: &str) -> Prepared {
    let total = text.len();
    let mut kept = String::with_capacity(total.min(MAX_BYTES));
    let mut dropped = 0;
    let mut truncated = false;
    for character in text.chars() {
        // A clipboard holding an `ESC` pastes that `ESC` into whatever reads
        // the clipboard next, so every control character goes except the two a
        // draft's own text is made of.
        if character.is_control() && !matches!(character, '\n' | '\t') {
            dropped += 1;
            continue;
        }
        if kept.len() + character.len_utf8() > MAX_BYTES {
            truncated = true;
            break;
        }
        kept.push(character);
    }
    Prepared {
        text: kept,
        total,
        dropped,
        truncated,
    }
}

/// The sequence that puts `prepared` on the terminal's clipboard.
///
/// `None` when there is nothing to carry: an empty payload still asks the
/// terminal to clear its clipboard, and a copy the user asked for must not
/// silently empty what was there.
pub fn sequence(prepared: &Prepared) -> Option<String> {
    if prepared.text.is_empty() {
        return None;
    }
    let mut encoded = String::with_capacity(OPEN.len() + prepared.text.len().div_ceil(3) * 4 + 1);
    encoded.push_str(OPEN);
    base64(prepared.text.as_bytes(), &mut encoded);
    encoded.push(CLOSE);
    Some(encoded)
}

/// Write one sequence in a single call and flush it.
///
/// One write is the point: the terminal reads the escape as a unit, so a
/// sequence split by an interrupted write is never half-visible.
pub fn write(out: &mut impl Write, sequence: &str) -> io::Result<()> {
    out.write_all(sequence.as_bytes())?;
    out.flush()
}

/// The standard base64 alphabet, with `=` padding.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Append `bytes` to `out` as standard base64.
///
/// Written out rather than pulled in as a dependency: the client encodes at most
/// one buffer per copy, and a crate for this much arithmetic would be a crate to
/// keep updated for no other use.
fn base64(bytes: &[u8], out: &mut String) {
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let third = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (first << 16) | (second << 8) | third;
        out.push(ALPHABET[(triple >> 18) as usize & 0x3f] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 0x3f] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(triple >> 6) as usize & 0x3f] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[triple as usize & 0x3f] as char);
        } else {
            out.push('=');
        }
    }
}
