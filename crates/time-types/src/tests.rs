//! Regressions for the stored instant: text, range, arithmetic and serde.

use crate::{Precision, Timestamp};

#[test]
fn serde_writes_the_stored_text_and_reads_offsets() {
    let at = Timestamp::from_timestamp(1, 200_000_000).expect("a representable instant");
    assert_eq!(
        serde_json::to_string(&at).expect("serializes"),
        "\"1970-01-01T00:00:01.200Z\""
    );

    let parsed: Timestamp = serde_json::from_str("\"2024-03-05T12:00:00+09:00\"").expect("accepts an offset");
    assert_eq!(parsed.to_rfc3339_opts(Precision::Seconds, true), "2024-03-05T03:00:00Z");
    let relaxed: Timestamp = serde_json::from_str("\"2024-3-5 12:00:00+0900\"").expect("the stored grammar accepts it");
    assert_eq!(relaxed, parsed);
    assert!(serde_json::from_str::<Timestamp>("\"2024-03-05T12:00:00\"").is_err());
    assert!(serde_json::from_str::<Timestamp>("1709596800").is_err());
}
