pub use horon_agent_core::util::*;
pub use horon_agent_provider_core::http_error_body;

use horon_agent_time::{Calendar, Timestamp};

/// The local calendar reading and its offset in seconds, from one lookup.
fn local_calendar(now: Timestamp) -> (Calendar, i32) {
    let (calendar, offset) = now.calendar_local();
    (calendar, offset.whole_seconds())
}

/// The `%Y` year text for the compact `YYYYMMDD` stamps, which [`Calendar::date`]
/// cannot serve because it carries separators. The rule is the one `date()`
/// applies: four zero-padded digits inside `0..=9999`, otherwise the ISO 8601
/// sign and five characters (`-0005`, `+12000`).
fn compact_year(calendar: &Calendar) -> String {
    if (0..10_000).contains(&calendar.year) {
        format!("{:04}", calendar.year)
    } else {
        format!("{:+05}", calendar.year)
    }
}

/// `YYYY-MM-DDTHH:MM:SS.f{3}` plus `±HHMM`, e.g. `2026-01-02T03:04:05.678+0900`.
fn stamp_with_offset(calendar: &Calendar, offset: i32) -> String {
    let (sign, offset) = if offset < 0 { ('-', -offset) } else { ('+', offset) };
    format!(
        "{}T{:02}:{:02}:{:02}.{:03}{sign}{:02}{:02}",
        calendar.date(),
        calendar.hour,
        calendar.minute,
        calendar.second,
        calendar.nanosecond / 1_000_000,
        offset / 3_600,
        (offset % 3_600) / 60,
    )
}

/// `YYYY-MM-DDTHH:MM:SS.f{3}` plus the numeric offset, e.g.
/// `2026-01-02T03:04:05.678+0900`.
pub fn offset_stamp_millis(now: Timestamp) -> String {
    let (calendar, offset) = local_calendar(now);
    stamp_with_offset(&calendar, offset)
}

/// Compact UTC stamp with milliseconds, e.g. `20260102T030405.678Z`.
pub fn utc_stamp_millis(now: Timestamp) -> String {
    let calendar = now.calendar_utc();
    format!(
        "{}{:02}{:02}T{:02}{:02}{:02}.{:03}Z",
        compact_year(&calendar),
        calendar.month,
        calendar.day,
        calendar.hour,
        calendar.minute,
        calendar.second,
        calendar.nanosecond / 1_000_000,
    )
}

/// Compact UTC stamp with whole seconds, e.g. `20260102T030405Z`.
pub fn utc_stamp_seconds(now: Timestamp) -> String {
    let calendar = now.calendar_utc();
    format!(
        "{}{:02}{:02}T{:02}{:02}{:02}Z",
        compact_year(&calendar),
        calendar.month,
        calendar.day,
        calendar.hour,
        calendar.minute,
        calendar.second,
    )
}

/// UTC calendar date, e.g. `2026-01-02`.
pub fn utc_date(now: Timestamp) -> String {
    now.calendar_utc().date()
}

/// UTC calendar month, e.g. `2026-01`.
pub fn utc_month(now: Timestamp) -> String {
    now.calendar_utc().month_key()
}

/// UTC date and minute, e.g. `2026-01-02 03:04`.
pub fn utc_minutes(now: Timestamp) -> String {
    let calendar = now.calendar_utc();
    format!("{} {:02}:{:02}", calendar.date(), calendar.hour, calendar.minute)
}

/// UTC file-name stamp, e.g. `2026-01-02-030405`.
pub fn utc_stamp_filename(now: Timestamp) -> String {
    let calendar = now.calendar_utc();
    format!(
        "{}-{:02}{:02}{:02}",
        calendar.date(),
        calendar.hour,
        calendar.minute,
        calendar.second,
    )
}

/// `YYYY-MM-DD` in the system's local offset, for log files and retention.
pub fn local_date(now: Timestamp) -> String {
    now.calendar_local().0.date()
}

/// The local date and the local wall-clock stamp of one instant, read from a
/// single local-offset lookup so a log line never straddles a zone change.
pub fn local_date_and_stamp_millis(now: Timestamp) -> (String, String) {
    let (calendar, offset) = local_calendar(now);
    (calendar.date(), stamp_with_offset(&calendar, offset))
}

/// Format an anyhow error including its full cause chain.
///
/// This preserves actionable upstream details such as HTTP status/body instead of
/// only showing the outermost context message.
pub fn format_error_chain(err: &anyhow::Error) -> String {
    let mut parts = Vec::new();
    for cause in err.chain() {
        let text = cause.to_string();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Some error types already print their source.
        if parts.last().is_some_and(|prev: &String| prev.contains(trimmed)) {
            continue;
        }
        parts.push(trimmed.to_string());
    }

    match parts.len() {
        0 => "unknown error".to_string(),
        1 => parts.remove(0),
        _ => parts.join(": "),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_error_chain_names_every_cause_once() {
        let refused = anyhow::anyhow!("connection refused");
        let error = refused
            .context("connect: connection refused")
            .context("cannot reach the server");
        assert_eq!(
            super::format_error_chain(&error),
            "cannot reach the server: connect: connection refused"
        );
    }
}
