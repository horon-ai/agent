use crate::tzdb_data::{IANA_ZONES, POSIX_RULES};
use crate::tzif::{LocalTimeResolution, PosixTz, ZoneRules};
use crate::{
    Date, Month, Precision, PrimitiveDateTime, Time, Timestamp, Timezone, TimezoneSetting, TimezoneSource, UtcOffset,
    active_timezone, detect_timezone_from_sources, set_active_timezone_setting,
};

#[test]
fn iana_names_normalize_case_and_reject_invalid_values() {
    assert_eq!(Timezone::parse_strict("Asia/Seoul").unwrap().as_str(), "Asia/Seoul");
    assert_eq!(Timezone::parse_strict("asia/seoul").unwrap().as_str(), "Asia/Seoul");
    assert_eq!(
        Timezone::parse_strict("  america/new_york  ").unwrap().as_str(),
        "America/New_York"
    );
    assert_eq!(Timezone::parse_strict("utc").unwrap().as_str(), "UTC");

    assert_eq!(TimezoneSetting::parse_strict("auto").unwrap(), TimezoneSetting::Auto);
    assert_eq!(TimezoneSetting::parse_strict("AUTO").unwrap(), TimezoneSetting::Auto);
    assert_eq!(
        TimezoneSetting::parse_strict("asia/tokyo").unwrap(),
        TimezoneSetting::Explicit(Timezone::parse_strict("Asia/Tokyo").unwrap())
    );

    for bad in [
        "",
        "   ",
        "Mars/Olympus",
        "Asia/FakeCity",
        "+09:00",
        "PST",
        "KST",
        "GMT+9",
    ] {
        let err = TimezoneSetting::parse_strict(bad).expect_err("must reject invalid timezone");
        let msg = err.to_string();
        assert!(msg.contains("unsupported timezone"), "{bad} -> {msg}");
        assert!(msg.contains("auto"), "{bad} -> {msg}");
        assert!(msg.contains("Asia/Seoul"), "{bad} -> {msg}");
    }
}

#[test]
fn os_detection_and_explicit_override_precedence() {
    // 1. TZ env wins over OS native tag.
    let (tz, raw) = detect_timezone_from_sources(
        |key| (key == "TZ").then(|| ":America/Chicago".to_string()),
        || Some("Asia/Seoul".to_string()),
    );
    assert_eq!(tz.as_str(), "America/Chicago");
    assert_eq!(raw.as_deref(), Some(":America/Chicago"));

    // 2. OS native tag applies when TZ is absent.
    let (tz, raw) = detect_timezone_from_sources(|_| None, || Some("/var/db/timezone/zoneinfo/Asia/Seoul".to_string()));
    assert_eq!(tz.as_str(), "Asia/Seoul");
    assert_eq!(raw.as_deref(), Some("/var/db/timezone/zoneinfo/Asia/Seoul"));

    // 3. Invalid or missing OS tag falls back cleanly to UTC.
    let (tz, raw) = detect_timezone_from_sources(|_| None, || Some("Not/A_Zone".to_string()));
    assert_eq!(tz, Timezone::UTC);
    assert_eq!(raw, None);

    // 4. Explicit user setting always overrides OS detection; auto returns to detected.
    let detected = Timezone::parse_strict("Asia/Seoul").unwrap();
    let explicit = TimezoneSetting::parse_strict("America/New_York").unwrap();
    assert_eq!(explicit.resolve(detected).as_str(), "America/New_York");
    assert_eq!(explicit.source(), TimezoneSource::User);
    assert_eq!(explicit.effective_display(detected), "America/New_York");

    let auto = TimezoneSetting::Auto;
    assert_eq!(auto.resolve(detected).as_str(), "Asia/Seoul");
    assert_eq!(auto.source(), TimezoneSource::Device);
    assert_eq!(auto.effective_display(detected), "auto (Asia/Seoul)");
}

#[test]
fn dst_spring_forward_and_fall_back_boundaries_match_literal_offsets() {
    let ny = Timezone::parse_strict("America/New_York").unwrap();

    // 2026-03-08 07:00:00Z: America/New_York springs from EST (-05:00) to EDT (-04:00).
    let before_spring: Timestamp = "2026-03-08T06:59:59Z".parse().unwrap();
    let at_spring: Timestamp = "2026-03-08T07:00:00Z".parse().unwrap();
    assert_eq!(
        ny.format_rfc3339(before_spring, Precision::Seconds),
        "2026-03-08T01:59:59-05:00"
    );
    assert_eq!(
        ny.format_rfc3339(at_spring, Precision::Seconds),
        "2026-03-08T03:00:00-04:00"
    );

    // 2026-11-01 06:00:00Z: America/New_York falls back from EDT (-04:00) to EST (-05:00).
    let before_fall: Timestamp = "2026-11-01T05:59:59Z".parse().unwrap();
    let at_fall: Timestamp = "2026-11-01T06:00:00Z".parse().unwrap();
    assert_eq!(
        ny.format_rfc3339(before_fall, Precision::Seconds),
        "2026-11-01T01:59:59-04:00"
    );
    assert_eq!(
        ny.format_rfc3339(at_fall, Precision::Seconds),
        "2026-11-01T01:00:00-05:00"
    );

    // Europe/London BST starts 2026-03-29 01:00:00Z (+00:00 -> +01:00).
    let london = Timezone::parse_strict("Europe/London").unwrap();
    let london_pre: Timestamp = "2026-03-29T00:59:59Z".parse().unwrap();
    let london_post: Timestamp = "2026-03-29T01:00:00Z".parse().unwrap();
    assert_eq!(
        london.format_rfc3339(london_pre, Precision::Seconds),
        "2026-03-29T00:59:59+00:00"
    );
    assert_eq!(
        london.format_rfc3339(london_post, Precision::Seconds),
        "2026-03-29T02:00:00+01:00"
    );

    // Southern hemisphere (Australia/Sydney): AEDT (+11:00) in Jan, AEST (+10:00) in Jul.
    let sydney = Timezone::parse_strict("Australia/Sydney").unwrap();
    let syd_summer: Timestamp = "2026-01-15T00:00:00Z".parse().unwrap();
    let syd_winter: Timestamp = "2026-07-15T00:00:00Z".parse().unwrap();
    assert_eq!(
        sydney.offset_at(syd_summer.utc()),
        UtcOffset::from_hms(11, 0, 0).unwrap()
    );
    assert_eq!(
        sydney.offset_at(syd_winter.utc()),
        UtcOffset::from_hms(10, 0, 0).unwrap()
    );

    // Half-hour and 45-minute DST zones (Australia/Lord_Howe +10:30/+11:00, Pacific/Chatham +12:45/+13:45).
    let lord_howe = Timezone::parse_strict("Australia/Lord_Howe").unwrap();
    assert_eq!(
        lord_howe.offset_at(syd_summer.utc()),
        UtcOffset::from_hms(11, 0, 0).unwrap()
    );
    assert_eq!(
        lord_howe.offset_at(syd_winter.utc()),
        UtcOffset::from_hms(10, 30, 0).unwrap()
    );
    let chatham = Timezone::parse_strict("Pacific/Chatham").unwrap();
    assert_eq!(
        chatham.offset_at(syd_summer.utc()),
        UtcOffset::from_hms(13, 45, 0).unwrap()
    );
    assert_eq!(
        chatham.offset_at(syd_winter.utc()),
        UtcOffset::from_hms(12, 45, 0).unwrap()
    );
}

#[test]
fn local_wall_clock_resolution_classifies_unique_gap_and_fold() {
    let ny = Timezone::parse_strict("America/New_York").unwrap();

    // Spring-forward gap: 2026-03-08 02:30 does not exist in America/New_York.
    let gap_local = PrimitiveDateTime::new(
        Date::from_calendar_date(2026, Month::March, 8).unwrap(),
        Time::from_hms(2, 30, 0).unwrap(),
    );
    match ny.resolve_local(gap_local) {
        LocalTimeResolution::Gap {
            before_offset,
            after_offset,
            shifted_utc_seconds,
        } => {
            assert_eq!(before_offset, UtcOffset::from_hms(-5, 0, 0).unwrap());
            assert_eq!(after_offset, UtcOffset::from_hms(-4, 0, 0).unwrap());
            let shifted = Timestamp::from_timestamp(shifted_utc_seconds, 0).unwrap();
            assert_eq!(
                ny.format_rfc3339(shifted, Precision::Seconds),
                "2026-03-08T03:30:00-04:00"
            );
        }
        other => panic!("expected Gap, got {other:?}"),
    }

    // Fall-back fold: 2026-11-01 01:30 occurs twice (-04:00 and -05:00).
    let fold_local = PrimitiveDateTime::new(
        Date::from_calendar_date(2026, Month::November, 1).unwrap(),
        Time::from_hms(1, 30, 0).unwrap(),
    );
    match ny.resolve_local(fold_local) {
        LocalTimeResolution::Ambiguous {
            earliest_utc_seconds,
            earliest_offset,
            latest_utc_seconds,
            latest_offset,
        } => {
            assert_eq!(earliest_offset, UtcOffset::from_hms(-4, 0, 0).unwrap());
            assert_eq!(latest_offset, UtcOffset::from_hms(-5, 0, 0).unwrap());
            assert_eq!(latest_utc_seconds - earliest_utc_seconds, 3600);
        }
        other => panic!("expected Ambiguous, got {other:?}"),
    }
}

#[test]
fn midnight_date_rollover_differs_across_timezones_for_same_utc_instant() {
    let seoul = Timezone::parse_strict("Asia/Seoul").unwrap();
    let ny = Timezone::parse_strict("America/New_York").unwrap();

    let before_seoul_midnight: Timestamp = "2026-12-14T14:59:59Z".parse().unwrap();
    let at_seoul_midnight: Timestamp = "2026-12-14T15:00:00Z".parse().unwrap();

    assert_eq!(seoul.calendar_of(before_seoul_midnight).0.date(), "2026-12-14");
    assert_eq!(seoul.calendar_of(at_seoul_midnight).0.date(), "2026-12-15");
    assert_eq!(
        seoul.format_wall_clock(at_seoul_midnight),
        "2026-12-15 00:00:00 +09:00 (Asia/Seoul)"
    );
    // The exact same UTC instant is still 2026-12-14 morning in New York (-05:00).
    assert_eq!(ny.calendar_of(at_seoul_midnight).0.date(), "2026-12-14");
    assert_eq!(
        ny.format_wall_clock(at_seoul_midnight),
        "2026-12-14 10:00:00 -05:00 (America/New_York)"
    );
}

#[test]
fn active_timezone_setting_drives_timestamp_local_conversion() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            set_active_timezone_setting(None);
        }
    }
    let _reset = Reset;

    let instant: Timestamp = "2026-12-14T15:00:00Z".parse().unwrap();
    set_active_timezone_setting(Some(TimezoneSetting::parse_strict("Asia/Seoul").unwrap()));
    assert_eq!(active_timezone().as_str(), "Asia/Seoul");
    assert_eq!(instant.local().date().to_string(), "2026-12-15");
    assert_eq!(instant.calendar_local().1, UtcOffset::from_hms(9, 0, 0).unwrap());

    set_active_timezone_setting(Some(TimezoneSetting::parse_strict("America/Los_Angeles").unwrap()));
    assert_eq!(active_timezone().as_str(), "America/Los_Angeles");
    assert_eq!(instant.local().date().to_string(), "2026-12-14");
    assert_eq!(instant.calendar_local().1, UtcOffset::from_hms(-8, 0, 0).unwrap());
}

#[test]
fn embedded_iana_catalog_and_posix_rules_all_parse_and_evaluate() {
    let sample_utc: Timestamp = "2026-07-01T12:00:00Z".parse().unwrap();
    for rule_str in POSIX_RULES {
        let posix = PosixTz::parse(rule_str).unwrap_or_else(|| panic!("failed to parse POSIX rule: {rule_str}"));
        let rules = ZoneRules::from_posix_only(posix);
        let offset = rules.offset_at_unix(sample_utc.timestamp());
        assert!(
            (-50_400..=50_400).contains(&offset),
            "out-of-range offset {offset} for {rule_str}"
        );
    }
    assert_eq!(IANA_ZONES.len(), 597);
    for &(name, _) in &IANA_ZONES {
        let tz = Timezone::parse_strict(name).unwrap_or_else(|err| panic!("failed to look up {name}: {err}"));
        assert_eq!(tz.as_str(), name);
    }
}
