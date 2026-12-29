//! Reading instructions a person wrote, in the encodings their tools save.

use std::io::{Error, ErrorKind};
use std::path::Path;

/// The text of `path` without its mark: UTF-8, or UTF-16 that says so, as
/// PowerShell's `>` writes it.
pub(crate) fn read(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    decode(bytes)
}

/// Decode raw instruction bytes as UTF-8 or BOM-marked UTF-16LE/BE.
///
/// Rejects UTF-32LE (`FF FE 00 00`), odd-length UTF-16 payloads, unpaired
/// surrogates, and non-UTF-8 encodings with [`ErrorKind::InvalidData`].
pub(crate) fn decode(bytes: Vec<u8>) -> std::io::Result<String> {
    if bytes.starts_with(&[0xff, 0xfe, 0x00, 0x00]) {
        return Err(not_text());
    }
    let unit: fn([u8; 2]) -> u16 = match bytes.get(..2) {
        Some([0xff, 0xfe]) => u16::from_le_bytes,
        Some([0xfe, 0xff]) => u16::from_be_bytes,
        _ => {
            let text = String::from_utf8(bytes).map_err(|_| not_text())?;
            return Ok(match text.strip_prefix('\u{feff}') {
                Some(unmarked) => unmarked.to_string(),
                None => text,
            });
        }
    };
    let (pairs, trailing) = bytes[2..].as_chunks::<2>();
    if !trailing.is_empty() {
        return Err(not_text());
    }
    let units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
    String::from_utf16(&units).map_err(|_| not_text())
}

fn not_text() -> Error {
    Error::new(ErrorKind::InvalidData, "not UTF-8 text")
}

/// The single-line prompt notice for an instruction file that could not be
/// decoded as UTF-8 or BOM-marked UTF-16.
pub(crate) fn unreadable_notice(path: &Path) -> String {
    let shown: String = path
        .display()
        .to_string()
        .chars()
        .filter(|ch| !ch.is_control())
        .map(|ch| if ch == '`' { '\'' } else { ch })
        .collect();
    format!(
        "(`{shown}` holds instructions, but it is not UTF-8 text and could not be read. Tell the user, who can save it as UTF-8.)"
    )
}

/// [`read`], with a line for the agent in place of what is no such text.
///
/// Left out in silence, the instructions look like rules the agent ignores:
/// nobody tells the user that a file saved as CP949 never arrived. Callers
/// must enforce regular-file and `restricted_paths` checks before calling.
pub fn read_or_say(path: &Path) -> std::io::Result<String> {
    match read(path) {
        Err(error) if error.kind() == ErrorKind::InvalidData => Ok(unreadable_notice(path)),
        read => read,
    }
}

#[cfg(test)]
mod tests {
    use super::{read, read_or_say, unreadable_notice};
    use std::path::Path;

    #[test]
    fn text_is_read_as_utf8_and_as_marked_utf16() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let read_as = |bytes: &[u8]| {
            std::fs::write(file.path(), bytes).unwrap();
            read(file.path()).map_err(|error| error.kind())
        };
        let little: Vec<u8> = "\u{feff}규칙 a".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let big: Vec<u8> = "\u{feff}규칙 a".encode_utf16().flat_map(u16::to_be_bytes).collect();
        for bytes in ["규칙 a".as_bytes(), "\u{feff}규칙 a".as_bytes(), &little, &big] {
            assert_eq!(read_as(bytes).as_deref(), Ok("규칙 a"));
        }
        assert_eq!(read_as("\u{feff}".as_bytes()).as_deref(), Ok(""));

        // UTF-32LE, UTF-32BE, odd-length UTF-16, unpaired surrogate, and CP949 must all fail.
        let utf32_le = [0xff, 0xfe, 0x00, 0x00, b'A', 0x00, 0x00, 0x00];
        let utf32_be = [0x00, 0x00, 0xfe, 0xff, 0x00, 0x00, 0x00, b'A'];
        let odd_utf16_le = [0xff, 0xfe, b'a', 0x00, b'b'];
        let odd_utf16_be = [0xfe, 0xff, 0x00, b'a', b'b'];
        let lone_surrogate = [0xff, 0xfe, 0x00, 0xd8];
        let cp949 = [0xb1, 0xd4, 0xc4, 0xa2];
        for invalid in [
            utf32_le.as_slice(),
            &utf32_be,
            &odd_utf16_le,
            &odd_utf16_be,
            &lone_surrogate,
            &cp949,
        ] {
            assert_eq!(read_as(invalid), Err(std::io::ErrorKind::InvalidData));
        }

        let said = read_or_say(file.path()).unwrap();
        assert!(said.contains("save it as UTF-8") && said.contains(&file.path().display().to_string()));
        assert!(read_or_say(&file.path().join("absent")).is_err());

        let sanitized = unreadable_notice(Path::new("/tmp/a`b\n@other.md"));
        assert!(!sanitized.contains('\n'), "{sanitized}");
        assert!(sanitized.contains("/tmp/a'b@other.md"), "{sanitized}");
    }
}
