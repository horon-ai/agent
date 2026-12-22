use super::*;

#[test]
fn disambiguate_keeps_utf8_paths_unchanged() {
    assert_eq!(disambiguate_display_path("src/app.rs", None), "src/app.rs");
    // Raw bytes that are valid UTF-8 also produce no suffix.
    assert_eq!(
        disambiguate_display_path("src/app.rs", Some(b"src/app.rs")),
        "src/app.rs"
    );
}

#[test]
fn disambiguate_appends_stable_hex_suffix_for_invalid_bytes() {
    assert_eq!(
        disambiguate_display_path("a\u{FFFD}.txt", Some(b"a\xff.txt")),
        "a\u{FFFD}.txt#b=ff"
    );
    assert_eq!(
        disambiguate_display_path("a\u{FFFD}.txt", Some(b"a\xfe.txt")),
        "a\u{FFFD}.txt#b=fe"
    );
    // Multiple invalid runs are joined with '.'.
    assert_eq!(
        disambiguate_display_path("a\u{FFFD}b\u{FFFD}\u{FFFD}.txt", Some(b"a\xffb\xfe\xfd.txt")),
        "a\u{FFFD}b\u{FFFD}\u{FFFD}.txt#b=ff.fe.fd"
    );
}

#[test]
fn path_bytes_hex_encodes_all_bytes() {
    assert_eq!(path_bytes_hex(b"a\xff.txt"), "61ff2e747874");
}
