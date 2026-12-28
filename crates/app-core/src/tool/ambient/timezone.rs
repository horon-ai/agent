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
    let now = Timestamp::now();
    let at = parse_wake_at(raw, tz, now)?;
    refuse_past(at, tz, now)?;
    Ok(at)
}

/// A task for a time that is over would run at once. That is seldom what was
/// meant: the usual cause is a wrong day or year.
fn refuse_past(at: Timestamp, tz: Timezone, now: Timestamp) -> Result<()> {
    if (now - at).whole_seconds() > 60 {
        bail!(
            "wake_at {} is in the past; it is {} now. Give a later time, or `wake_in_minutes`",
            tz.format_wall_clock(at),
            tz.format_wall_clock(now)
        );
    }
    Ok(())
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
    fn a_time_that_is_over_is_refused_and_the_message_says_what_time_it_is() {
        let tz = Timezone::parse_strict("Asia/Seoul").expect("a zone");
        let now: Timestamp = "2026-12-28T15:00:00Z".parse().expect("a time");
        let at = |raw: &str| parse_wake_at(raw, tz, now).and_then(|at| refuse_past(at, tz, now));
        for ahead in ["2026-12-29 09:00", "tomorrow 09:00", "2026-12-28T14:59:30Z"] {
            assert!(at(ahead).is_ok(), "{ahead}");
        }
        let refused = at("2025-12-29 09:00").expect_err("last year").to_string();
        assert!(
            refused.contains("2025-12-29 09:00") && refused.contains("2026-12-29 00:00"),
            "{refused}"
        );
    }
}
