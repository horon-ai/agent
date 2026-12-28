//! What git writes above the hunks of a file: the names, quoted when they hold
//! anything but plain ASCII, and changes that have no hunks.

use anyhow::Result;
use std::borrow::Cow;

/// The name in a `---` or `+++` line, without the date some tools add.
pub(crate) fn name(header: &str) -> Cow<'_, str> {
    let header = header.trim();
    match quoted(header) {
        Some((name, _)) => Cow::Owned(name),
        None => Cow::Borrowed(header.split('\t').next().unwrap_or("").trim()),
    }
}

/// The path both sides of a `diff --git` line name. `None` when they differ,
/// which a line about renaming says more clearly.
pub(crate) fn same_path(line: &str) -> Option<Cow<'_, str>> {
    let names = line.strip_prefix("diff --git ")?.trim_end();
    if let Some((old, rest)) = quoted(names) {
        let new = name(rest);
        let old = old.strip_prefix("a/").unwrap_or(&old);
        return (new.strip_prefix("b/").unwrap_or(&new) == old).then(|| Cow::Owned(old.to_string()));
    }
    // Neither name is marked off, but they are equally long.
    let middle = names.len().checked_sub(1)? / 2;
    let (old, new) = (names.get(..middle)?, names.get(middle..)?.strip_prefix(' ')?);
    let old = old.strip_prefix("a/").unwrap_or(old);
    (new.strip_prefix("b/").unwrap_or(new) == old).then_some(Cow::Borrowed(old))
}

/// A name in C quotes as git writes it, and the text after it.
fn quoted(text: &str) -> Option<(String, &str)> {
    let mut rest = text.strip_prefix('"')?.bytes().enumerate();
    let mut name = Vec::new();
    while let Some((at, byte)) = rest.next() {
        let byte = match byte {
            b'"' => {
                let Ok(name) = String::from_utf8(name) else {
                    return None;
                };
                return Some((name, text.get(at + 2..)?));
            }
            b'\\' => match rest.next()?.1 {
                b'a' => 7,
                b'b' => 8,
                b't' => b'\t',
                b'n' => b'\n',
                b'v' => 11,
                b'f' => 12,
                b'r' => b'\r',
                high @ b'0'..=b'3' => {
                    let mut digit = || Some(rest.next()?.1).filter(|digit| (b'0'..=b'7').contains(digit));
                    let (middle, low) = (digit()?, digit()?);
                    (high - b'0') << 6 | (middle - b'0') << 3 | (low - b'0')
                }
                plain => plain,
            },
            plain => plain,
        };
        name.push(byte);
    }
    None
}

/// The lines between `diff --git` and the hunks.
#[derive(Debug, Default)]
pub(super) struct FileHeader<'a> {
    /// The path, when both sides have the same.
    pub(super) path: Option<Cow<'a, str>>,
    pub(super) is_new: bool,
    pub(super) is_delete: bool,
    /// The mode git would set, when that is more than a plain file has.
    pub(super) mode: Option<&'a str>,
}

/// Read the header that starts at `lines[*i]` and move `*i` behind it.
///
/// A change that this tool cannot make is an error: leaving it out would report
/// a patch as applied that is not.
pub(super) fn parse<'a>(lines: &[&'a str], i: &mut usize) -> Result<FileHeader<'a>> {
    let title = lines[*i];
    let mut header = FileHeader {
        path: same_path(title),
        ..FileHeader::default()
    };
    let mut from = "";
    *i += 1;
    while let Some(line) = lines.get(*i) {
        if let Some(mode) = line.strip_prefix("new file mode ") {
            header.is_new = true;
            header.mode = Some(mode.trim()).filter(|mode| *mode != "100644");
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            header.mode = Some(mode.trim());
        } else if line.starts_with("deleted file mode ") {
            header.is_delete = true;
        } else if let Some(name) = line
            .strip_prefix("rename from ")
            .or_else(|| line.strip_prefix("copy from "))
        {
            from = name;
        } else if let Some(to) = line.strip_prefix("rename to ") {
            anyhow::bail!(
                "the patch renames {from} to {to}, which this tool does only with `*** Move to: ` in a \
                 `*** Begin Patch` envelope"
            );
        } else if let Some(to) = line.strip_prefix("copy to ") {
            anyhow::bail!("the patch copies {from} to {to}; copy the file with `bash` and patch the copy");
        } else if line.starts_with("Binary files ") || *line == "GIT binary patch" {
            anyhow::bail!("the patch changes a binary file ({title}); use `bash` with `git apply` for it");
        } else if !["old mode ", "similarity index ", "dissimilarity index ", "index "]
            .iter()
            .any(|known| line.starts_with(known))
        {
            break;
        }
        *i += 1;
    }
    if header.mode == Some("120000") {
        anyhow::bail!("the patch makes a symbolic link ({title}); use `bash` with `ln -s` for it");
    }
    Ok(header)
}
