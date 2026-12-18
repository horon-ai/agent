//! ACP v2 `git_patch` rendering.
//!
//! A v2 `patch` payload is one or more `diff --git` sections in git's `-p`
//! format with one difference: every path is absolute, including `rename from`
//! and `rename to`, and no `a/` or `b/` prefix is used. Everything else follows
//! git: `/dev/null` on the missing side of an added or deleted file, `new file
//! mode` and `deleted file mode`, `rename from`/`rename to` for a move, and
//! quoting for paths that would otherwise break the header lines.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use similar::TextDiff;

/// One file entry of a `git_patch` payload.
pub struct PatchFile<'a> {
    /// Destination path, absolute.
    pub path: &'a str,
    /// Source path of a move, absolute. `None` for an add, delete or modify.
    pub old_path: Option<&'a str>,
    /// Contents before the change. `None` means the file did not exist.
    pub old_text: Option<&'a str>,
    /// Contents after the change. `None` means the file no longer exists.
    pub new_text: Option<&'a str>,
}

/// Render `files` as consecutive `diff --git` sections.
///
/// A file whose text is unchanged and that is not a move contributes no section:
/// an empty section would claim a change the entry does not describe.
///
/// Paths must be absolute. A relative path fails a debug assertion, because the
/// v2 contract says "absolute" and silently emitting a relative header would
/// produce a patch a client cannot place.
pub fn git_patch(files: &[PatchFile<'_>]) -> String {
    let mut patch = String::new();
    for file in files {
        assert_absolute(file.path);
        if let Some(old_path) = file.old_path {
            assert_absolute(old_path);
        }
        patch.push_str(&render(file));
    }
    patch
}

/// Encode `bytes` as standard base64 (RFC 4648, padded), the encoding the v2
/// `content` blocks use.
pub fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

fn assert_absolute(path: &str) {
    debug_assert!(
        std::path::Path::new(path).is_absolute(),
        "path must be absolute: {path:?}"
    );
}

fn render(file: &PatchFile<'_>) -> String {
    let path = quote_path(file.path);
    let new_header = file_header_path(file.path);
    match (file.old_path, file.old_text, file.new_text) {
        (Some(old_path), old_text, new_text) => {
            let old = quote_path(old_path);
            let mut section = format!("diff --git {old} {path}\nrename from {old}\nrename to {path}\n");
            let old_text = old_text.unwrap_or_default();
            let new_text = new_text.unwrap_or_default();
            if old_text != new_text {
                section.push_str(&hunks(&file_header_path(old_path), &new_header, old_text, new_text));
            }
            section
        }
        (None, None, Some(new_text)) => {
            let mut section = format!("diff --git {path} {path}\nnew file mode 100644\n");
            section.push_str(&hunks("/dev/null", &new_header, "", new_text));
            section
        }
        (None, Some(old_text), None) => {
            let mut section = format!("diff --git {path} {path}\ndeleted file mode 100644\n");
            section.push_str(&hunks(&new_header, "/dev/null", old_text, ""));
            section
        }
        (None, old_text, new_text) => {
            let old_text = old_text.unwrap_or_default();
            let new_text = new_text.unwrap_or_default();
            if old_text == new_text {
                return String::new();
            }
            let mut section = format!("diff --git {path} {path}\n");
            section.push_str(&hunks(&new_header, &new_header, old_text, new_text));
            section
        }
    }
}

/// Unified hunks at git's default context radius, behind the given headers.
///
/// `similar` writes the `---`/`+++` pair only when at least one hunk exists,
/// which matches git: a file with no content change has no hunk and no headers.
fn hunks(old_header: &str, new_header: &str, old: &str, new: &str) -> String {
    TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(old_header, new_header)
        .to_string()
}

/// True when git would quote `path` with its default `core.quotePath=true`:
/// any byte below 0x20, DEL, a byte above ASCII, a quote, or a backslash.
fn needs_quote(path: &str) -> bool {
    path.bytes()
        .any(|byte| byte < 0x20 || byte == 0x7f || byte >= 0x80 || byte == b'"' || byte == b'\\')
}

/// Quote `path` the way git quotes an unusual path.
///
/// An ordinary path stays bare. Anything `needs_quote` reports is wrapped in
/// double quotes with git's C escapes, which is the form git's own patch reader
/// unquotes back to the original path.
fn quote_path(path: &str) -> String {
    if !needs_quote(path) {
        return path.to_owned();
    }
    let mut quoted = String::with_capacity(path.len() + 2);
    quoted.push('"');
    for byte in path.bytes() {
        match byte {
            b'\n' => quoted.push_str("\\n"),
            b'\r' => quoted.push_str("\\r"),
            b'\t' => quoted.push_str("\\t"),
            0x07 => quoted.push_str("\\a"),
            0x08 => quoted.push_str("\\b"),
            0x0b => quoted.push_str("\\v"),
            0x0c => quoted.push_str("\\f"),
            b'\\' => quoted.push_str("\\\\"),
            b'"' => quoted.push_str("\\\""),
            0x20..=0x7e => quoted.push(char::from(byte)),
            other => quoted.push_str(&format!("\\{other:03o}")),
        }
    }
    quoted.push('"');
    quoted
}

/// The path field after `--- ` or `+++ `.
///
/// git ends that field with a tab when the path contains a space, quoted or not,
/// because the unified header lets a tab separate the path from a timestamp.
fn file_header_path(path: &str) -> String {
    let mut header = quote_path(path);
    if path.contains(' ') {
        header.push('\t');
    }
    header
}
