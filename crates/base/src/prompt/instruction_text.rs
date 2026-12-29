//! Reading instructions a person wrote, in the encodings their tools save.

use std::io::{Error, ErrorKind};
use std::path::Path;

/// The text of `path` without its mark: UTF-8, or UTF-16 that says so, as
/// PowerShell's `>` writes it.
pub(crate) fn read(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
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
    let units: Vec<u16> = bytes[2..].as_chunks().0.iter().map(|pair| unit(*pair)).collect();
    String::from_utf16(&units).map_err(|_| not_text())
}

fn not_text() -> Error {
    Error::new(ErrorKind::InvalidData, "not UTF-8 text")
}

/// [`read`], with a line for the agent in place of what is no such text.
///
/// Left out in silence, the instructions look like rules the agent ignores:
/// nobody tells the user that a file saved as CP949 never arrived.
pub fn read_or_say(path: &Path) -> std::io::Result<String> {
    match read(path) {
        Err(error) if error.kind() == ErrorKind::InvalidData => Ok(format!(
            "(`{}` holds instructions, but it is not UTF-8 text and could not be read. Tell the user, who can save it as UTF-8.)",
            path.display()
        )),
        read => read,
    }
}

#[cfg(test)]
mod tests {
    use super::{read, read_or_say};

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
        // "규칙" in CP949.
        let cp949 = read_as(&[0xb1, 0xd4, 0xc4, 0xa2]);
        assert_eq!(cp949, Err(std::io::ErrorKind::InvalidData));
        let said = read_or_say(file.path()).unwrap();
        assert!(said.contains("save it as UTF-8") && said.contains(&file.path().display().to_string()));
        assert!(read_or_say(&file.path().join("absent")).is_err());
    }
}
