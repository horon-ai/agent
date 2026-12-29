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

/// Containers often set `TZ=KST-9`: `date` follows such a rule, so horon does.
#[test]
fn a_posix_rule_in_tz_names_a_zone_with_its_offsets() {
    let detect = |raw: &str| {
        let (zone, _) = crate::detect_timezone_from_sources(|_| Some(raw.to_string()), || None);
        zone.as_str()
    };
    let detect_with_os = |raw: &str| {
        let (zone, _) =
            crate::detect_timezone_from_sources(|_| Some(raw.to_string()), || Some("Asia/Tokyo".to_string()));
        zone.as_str()
    };
    assert_eq!(detect("KST-9"), "Etc/GMT-9");
    assert_eq!(detect("<+09>-9"), "Etc/GMT-9");
    assert_eq!(detect("<-03>3"), "Etc/GMT+3");
    assert_eq!(detect("UTC+3"), "Etc/GMT+3");
    assert_eq!(detect("UTC0"), "UTC");
    assert_eq!(detect("GMT0"), "GMT0");
    assert_eq!(detect("Nope/Zone"), "UTC");
    // Malformed or out-of-range POSIX rules fall back to the host OS timezone.
    for invalid in ["Nope/Zone", ":KST-9", "FOO-0:60", "FOO-2:60", "FOO-25", "FOO-24:00:01"] {
        assert_eq!(detect_with_os(invalid), "Asia/Tokyo", "{invalid}");
    }
    let winter = Timestamp::from_timestamp(1_767_000_000, 0).expect("a representable instant");
    let summer = Timestamp::from_timestamp(1_751_328_000, 0).expect("a representable instant");
    let zone = |name| crate::Timezone::parse_strict(name).expect("a zone");
    for (rule, same) in [
        ("KST-9", "Asia/Seoul"),
        ("IST-5:30", "Asia/Kolkata"),
        ("IST-05:30", "Asia/Kolkata"),
        ("IST-5:30:00", "Asia/Kolkata"),
        ("NPT-5:45", "Asia/Kathmandu"),
        ("CET-1CEST,M3.5.0,M10.5.0/3", "Europe/Berlin"),
        ("CET-1CEST,M3.5.0/2,M10.5.0/3", "Europe/Berlin"),
        ("EST5EDT,M3.2.0/2,M11.1.0/2", "America/New_York"),
    ] {
        let (left, right) = (zone(detect(rule)), zone(same));
        for instant in [winter, summer] {
            assert_eq!(
                left.to_local(instant).offset(),
                right.to_local(instant).offset(),
                "{rule} at {instant}"
            );
        }
    }
}
