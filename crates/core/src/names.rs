//! File names whose characters are stored in pieces.
//!
//! macOS programs save `한글.txt` or `café.md` with each letter split into its
//! parts (NFD). A model and an input method write whole letters (NFC). The two
//! look the same and are different bytes, so on Linux and Windows the file is
//! not found, and writing to it makes a second file with the same looks.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// `text` with whole letters, the form to compare names in.
pub fn composed(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || is_nfc(text) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// Whether some letter of `text` is stored in parts.
pub fn has_pieces(text: &str) -> bool {
    !text.is_ascii() && !is_nfc(text)
}

/// `text` with each letter split into its parts.
pub fn in_pieces(text: &str) -> String {
    text.nfd().collect()
}

/// `text` spelled in pieces, when `content` holds it only that way.
pub fn as_spelled_in(content: &str, text: &str) -> Option<String> {
    if text.is_ascii() || content.contains(text) || !has_pieces(content) {
        return None;
    }
    let pieces = in_pieces(text);
    (pieces != text && content.contains(&pieces)).then_some(pieces)
}

/// `path` spelled as its names are stored, when it names something under `base`
/// that exists only in the other spelling.
///
/// A path that exists as written stays as it is. The part that does not exist in
/// either spelling keeps the caller's, so a new file lands in the folder meant.
pub fn as_stored(base: &Path, path: &str) -> Option<String> {
    if path.is_ascii() || base.join(path).symlink_metadata().is_ok() {
        return None;
    }
    let mut stored = PathBuf::new();
    let mut changed = false;
    let mut components = Path::new(path).components();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            stored.push(component);
            continue;
        };
        if base.join(&stored).join(name).symlink_metadata().is_ok() {
            stored.push(name);
            continue;
        }
        let wanted = composed(name.to_str()?);
        let folder = base.join(&stored);
        let folder = if folder.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &folder
        };
        let mut found = None;
        if let Ok(entries) = std::fs::read_dir(folder) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_str().is_some_and(|name| composed(name) == wanted) {
                    found = Some(name);
                    break;
                }
            }
        }
        let Some(found) = found else {
            stored.push(name);
            stored.extend(components);
            break;
        };
        stored.push(found);
        changed = true;
    }
    changed.then(|| stored.to_str().map(str::to_owned)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> String {
        text.nfd().collect()
    }

    /// Runs where names are bytes. macOS finds either spelling by itself.
    #[test]
    fn a_name_stored_in_pieces_is_found_by_its_whole_letters() {
        let base = std::env::temp_dir().join(format!("horon-names-{}", std::process::id()));
        let folder = split("폴더");
        std::fs::create_dir_all(base.join(&folder)).expect("a folder");
        std::fs::write(base.join(&folder).join(split("한글.txt")), "x").expect("a file");
        let stored = |path: &str| as_stored(&base, path);

        if base.join("폴더").symlink_metadata().is_err() {
            assert_eq!(stored("폴더/한글.txt"), Some(split("폴더/한글.txt")));
            // The new file keeps the spelling it was asked for.
            assert_eq!(stored("폴더/새로/글.txt"), Some(format!("{folder}/새로/글.txt")));
            assert_eq!(stored("폴더/새글.txt"), Some(format!("{folder}/새글.txt")));
            let absolute = base.join("폴더").to_string_lossy().into_owned();
            assert_eq!(stored(&absolute), Some(split(&absolute)));
        }
        assert_eq!(stored("없음.txt"), None);
        assert_eq!(stored(&split("폴더/한글.txt")), None);
        assert_eq!(stored("plain.txt"), None);
        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn as_spelled_in_only_rewrites_when_content_holds_the_decomposed_text() {
        let nfd_file = in_pieces("첫째 줄\n둘째 줄\n");
        assert_eq!(as_spelled_in(&nfd_file, "둘째 줄"), Some(in_pieces("둘째 줄")));
        assert_eq!(as_spelled_in(&nfd_file, "없는 줄"), None);

        // Unrelated NFD or a non-NFC singleton (Ohm U+2126) must not rewrite NFC text.
        let mixed = format!("// {}\n서울\r\n부산\r\n", in_pieces("café"));
        assert_eq!(as_spelled_in(&mixed, "서울\n부산"), None);
        let singleton = "\u{2126}\r\n서울\r\n부산\r\n";
        assert_eq!(as_spelled_in(singleton, "서울\n부산"), None);
    }
}
