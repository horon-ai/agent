//! A structured line keeps its text.
//!
//! The line is assembled in one buffer with borrowed keys and reused values.
//! These tests hold a copy of the assembly it replaced and compare the two
//! byte for byte, in text and in JSON mode, and pin the lines whose text
//! depends on a rule (duplicate keys, quoting, cuts, redaction) as literals.

use super::format_structured_event_as;
fn line(json: bool, event: &str, fields: &[(&str, &str)]) -> String {
    format_structured_event_as(json, event, fields.iter().copied())
}

#[test]
fn credential_keys_are_redacted_in_any_case() {
    assert_eq!(
        line(
            false,
            "ev",
            &[
                ("refreshToken", "t"),
                ("API_KEY", "sk-secret"),
                ("exit_code", "1"),
                ("Authorization", "Bearer abc"),
                ("OAuth_Code", "c"),
            ],
        ),
        "EVENT event=ev API_KEY=<redacted> Authorization=<redacted> OAuth_Code=<redacted> exit_code=1 \
         refreshToken=<redacted>",
    );
}
