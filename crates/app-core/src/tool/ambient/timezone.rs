//! Timezone-aware parsing and display for scheduled task timestamps.
//!
//! Stored `ScheduledItem.scheduled_for` values remain UTC [`Timestamp`]s; this
//! module converts unzoned local wall-clock and relative day expressions
//! (`today HH:MM`, `tomorrow HH:MM`, `오늘 HH:MM`, `내일 HH:MM`,
//! `YYYY-MM-DD HH:MM`) in the session's active IANA timezone to UTC and formats
//! scheduled times back in that timezone for human display.

use anyhow::{Result, bail};
use horon_agent_time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, Timestamp, Timezone};

/// Parse a `wake_at` value in the session's effective timezone, returning a UTC
/// [`Timestamp`] for storage.
pub(super) fn parse_wake_at_for_session(raw: &str, session_id: &str) -> Result<Timestamp> {
    let tz = crate::timezone::effective_session_timezone(session_id);
    parse_wake_at(raw, tz, Timestamp::now())
}

/// Format a stored UTC `scheduled_for` timestamp for human output in the
/// active (or session-specific) timezone.
pub(super) fn format_scheduled_time(ts: Timestamp, session_id: Option<&str>) -> String {
    let tz = session_id
        .map(crate::timezone::effective_session_timezone)
        .unwrap_or_else(|| crate::config::config().effective_timezone());
    tz.format_wall_clock(ts)
}

/// Parse `raw` as either an explicit-offset RFC 3339 timestamp or a local wall-clock
/// / relative-day expression evaluated in `tz` relative to `now`.
pub(super) fn parse_wake_at(raw: &str, tz: Timezone, now: Timestamp) -> Result<Timestamp> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Invalid wake_at timestamp: value cannot be empty");
    }

    // Explicit RFC 3339 with `Z` or numeric offset always preserves its exact instant.
    if let Ok(ts) = trimmed.parse::<Timestamp>() {
        return Ok(ts);
    }

    // Relative day prefixes (`today`/`오늘`, `tomorrow`/`내일`, `yesterday`/`어제`) + `HH:MM[:SS]`.
    if let Some((day_offset, time_part)) = split_relative_day(trimmed) {
        let local_today = tz.to_local(now).date();
        let date = shift_date(local_today, day_offset)
            .ok_or_else(|| anyhow::anyhow!("Invalid wake_at timestamp: date out of range for '{trimmed}'"))?;
        let time = parse_hms(time_part)
            .ok_or_else(|| anyhow::anyhow!("Invalid wake_at time '{time_part}': expected HH:MM or HH:MM:SS"))?;
        return Ok(resolve_local_to_utc(PrimitiveDateTime::new(date, time), tz));
    }

    // Unzoned local wall-clock datetime (`YYYY-MM-DD HH:MM[:SS]` or `YYYY-MM-DDTHH:MM[:SS]`).
    if let Some(local) = parse_naive_datetime(trimmed) {
        return Ok(resolve_local_to_utc(local, tz));
    }

    bail!(
        "Invalid wake_at timestamp '{trimmed}': expected RFC 3339 (e.g. 2026-12-14T21:00:00+09:00), \
         local wall-clock 'YYYY-MM-DD HH:MM' (in {}), or 'today/tomorrow HH:MM'",
        tz.as_str()
    )
}

fn resolve_local_to_utc(local: PrimitiveDateTime, tz: Timezone) -> Timestamp {
    let utc_secs = tz.resolve_local(local).earliest_or_shifted_utc_seconds();
    OffsetDateTime::from_unix_timestamp(utc_secs)
        .map(Timestamp::from)
        .unwrap_or_else(|_| Timestamp::from(local.assume_utc()))
}

fn split_relative_day(input: &str) -> Option<(i32, &str)> {
    let mut parts = input.split_whitespace();
    let head = parts.next()?;
    let time_part = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let offset = match head.to_ascii_lowercase().as_str() {
        "today" => 0,
        "tomorrow" => 1,
        "yesterday" => -1,
        _ => match head {
            "오늘" => 0,
            "내일" => 1,
            "어제" => -1,
            _ => return None,
        },
    };
    Some((offset, time_part))
}

fn shift_date(date: Date, delta_days: i32) -> Option<Date> {
    match delta_days {
        0 => Some(date),
        1 => date.next_day(),
        -1 => date.previous_day(),
        _ => None,
    }
}

fn parse_naive_datetime(input: &str) -> Option<PrimitiveDateTime> {
    let (date_str, time_str) = input
        .split_once('T')
        .or_else(|| input.split_once('t'))
        .or_else(|| input.split_once(' '))?;
    let date = parse_ymd(date_str.trim())?;
    let time = parse_hms(time_str.trim())?;
    Some(PrimitiveDateTime::new(date, time))
}

fn parse_ymd(input: &str) -> Option<Date> {
    let mut parts = input.split('-');
    let Ok(year) = parts.next()?.parse::<i32>() else {
        return None;
    };
    let Ok(month_num) = parts.next()?.parse::<u8>() else {
        return None;
    };
    let Ok(day) = parts.next()?.parse::<u8>() else {
        return None;
    };
    if parts.next().is_some() {
        return None;
    }
    let Ok(month) = Month::try_from(month_num) else {
        return None;
    };
    let Ok(date) = Date::from_calendar_date(year, month, day) else {
        return None;
    };
    Some(date)
}

fn parse_hms(input: &str) -> Option<Time> {
    let mut parts = input.split(':');
    let hour_s = parts.next()?;
    let min_s = parts.next()?;
    let sec_s = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if hour_s.len() > 2 || min_s.len() != 2 {
        return None;
    }
    let Ok(hour) = hour_s.parse::<u8>() else {
        return None;
    };
    let Ok(min) = min_s.parse::<u8>() else {
        return None;
    };
    let sec: u8 = match sec_s {
        Some(s) if s.len() == 2 => match s.parse() {
            Ok(v) => v,
            Err(_) => return None,
        },
        Some(_) => return None,
        None => 0,
    };
    let Ok(time) = Time::from_hms(hour, min, sec) else {
        return None;
    };
    Some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_rfc3339_preserves_exact_utc_instant() {
        let seoul = Timezone::parse_strict("Asia/Seoul").expect("seoul");
        let now = "2026-06-15T16:00:00Z".parse::<Timestamp>().expect("now");
        let parsed = parse_wake_at("2026-06-16T09:00:00+09:00", seoul, now).expect("rfc3339");
        assert_eq!(parsed.to_rfc3339(), "2026-06-16T00:00:00+00:00");
    }

    #[test]
    fn unzoned_local_and_relative_expressions_follow_active_timezone_across_midnight() {
        let seoul = Timezone::parse_strict("Asia/Seoul").expect("seoul");
        let ny = Timezone::parse_strict("America/New_York").expect("ny");
        // 2026-06-15 16:30 UTC is 2026-06-16 01:30 in Seoul, 2026-06-15 12:30 in New York.
        let now = "2026-06-15T16:30:00Z".parse::<Timestamp>().expect("now");

        let seoul_local = parse_wake_at("2026-06-16 09:00", seoul, now).expect("seoul local");
        assert_eq!(seoul_local.to_rfc3339(), "2026-06-16T00:00:00+00:00");

        let seoul_today = parse_wake_at("오늘 09:00", seoul, now).expect("seoul today");
        assert_eq!(seoul_today.to_rfc3339(), "2026-06-16T00:00:00+00:00");

        let seoul_tomorrow = parse_wake_at("내일 09:00", seoul, now).expect("seoul tomorrow");
        assert_eq!(seoul_tomorrow.to_rfc3339(), "2026-06-17T00:00:00+00:00");

        let ny_today = parse_wake_at("today 18:00", ny, now).expect("ny today");
        assert_eq!(ny_today.to_rfc3339(), "2026-06-15T22:00:00+00:00");

        let ny_tomorrow = parse_wake_at("tomorrow 09:00", ny, now).expect("ny tomorrow");
        assert_eq!(ny_tomorrow.to_rfc3339(), "2026-06-16T13:00:00+00:00");
    }

    #[test]
    fn dst_spring_forward_gap_and_fall_back_fold_resolve_deterministically() {
        let ny = Timezone::parse_strict("America/New_York").expect("ny");
        let now = "2026-01-01T00:00:00Z".parse::<Timestamp>().expect("now");

        // 2026-03-08 02:30 in America/New_York is skipped -> shifted forward 1h to 03:30 EDT (07:30 UTC).
        let gap = parse_wake_at("2026-03-08 02:30", ny, now).expect("dst gap");
        assert_eq!(gap.to_rfc3339(), "2026-03-08T07:30:00+00:00");

        // 2026-11-01 01:30 in America/New_York occurs twice -> picks earliest (01:30 EDT = 05:30 UTC).
        let fold = parse_wake_at("2026-11-01 01:30", ny, now).expect("dst fold");
        assert_eq!(fold.to_rfc3339(), "2026-11-01T05:30:00+00:00");
    }

    #[test]
    fn invalid_wake_at_inputs_fail_with_clear_error() {
        let seoul = Timezone::parse_strict("Asia/Seoul").expect("seoul");
        let now = "2026-06-15T16:30:00Z".parse::<Timestamp>().expect("now");
        for bad in ["", "next tuesday", "2026-13-01 09:00", "today 25:00"] {
            assert!(parse_wake_at(bad, seoul, now).is_err(), "expected error for {bad:?}");
        }
    }
}
