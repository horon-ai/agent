//! The kept buffers of a structured line: reuse, release, and the rules a
//! field goes through on its way into the line.

use super::*;
#[test]
fn a_value_with_a_line_break_a_query_or_extra_length_is_sanitized() {
    let over = "v".repeat(MAX_LOG_VALUE_BYTES + 1);
    let mut buffers = EventBuffers::new();
    buffers.compose(
        false,
        "a\nb",
        [
            ("note", "one\ntwo\tthree"),
            ("over", over.as_str()),
            ("url", "https://example.test/cb?code=secret"),
        ],
    );
    assert_eq!(
        buffers.message(),
        format!(
            "EVENT event=\"a b\" note=\"one two three\" over={}... url=https://example.test/cb?<redacted>",
            "v".repeat(MAX_LOG_VALUE_BYTES)
        )
    );
}
