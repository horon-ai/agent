//! RFC 8536 TZif binary reader and POSIX TZ rule evaluator.
//!
//! Computes exact UTC offsets (including Daylight Saving Time transitions) for
//! any IANA timezone with zero external dependencies. On Unix hosts with
//! `/usr/share/zoneinfo` (or `$TZDIR`), historical TZif transitions are loaded
//! and cached; when zoneinfo files are unavailable (such as Windows or minimal
//! containers), evaluation seamlessly uses the embedded POSIX TZ rule table.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, UtcOffset};

/// Resolution of a wall-clock local datetime in a specific timezone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalTimeResolution {
    /// Unambiguous local wall-clock instant.
    Unique { utc_seconds: i64, offset: UtcOffset },
    /// Fall-back DST fold: the wall-clock time occurred twice.
    Ambiguous {
        earliest_utc_seconds: i64,
        earliest_offset: UtcOffset,
        latest_utc_seconds: i64,
        latest_offset: UtcOffset,
    },
    /// Spring-forward DST gap: the wall-clock time was skipped.
    /// `shifted_utc_seconds` is the instant shifted forward across the gap into
    /// `after_offset`.
    Gap {
        before_offset: UtcOffset,
        after_offset: UtcOffset,
        shifted_utc_seconds: i64,
    },
}

impl LocalTimeResolution {
    /// Deterministic UTC timestamp selection for scheduling and parsing:
    /// unique instant, first (pre-transition) occurrence on fall-back fold, or
    /// gap-forwarded instant on spring-forward gap.
    pub const fn earliest_or_shifted_utc_seconds(self) -> i64 {
        match self {
            Self::Unique { utc_seconds, .. } => utc_seconds,
            Self::Ambiguous {
                earliest_utc_seconds, ..
            } => earliest_utc_seconds,
            Self::Gap {
                shifted_utc_seconds, ..
            } => shifted_utc_seconds,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransitionDate {
    /// `Mm.n.d`: month `1..=12`, week `1..=5` (`5` = last), weekday `0..=6` (`0` = Sun).
    MonthWeekDay { month: u8, week: u8, weekday: u8 },
    /// `Jn`: 1-based Julian day `1..=365`, ignoring Feb 29.
    JulianNoLeap(u16),
    /// `n`: 0-based day of year `0..=365`, counting Feb 29 in leap years.
    ZeroBasedDay(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TransitionRule {
    date: TransitionDate,
    /// Seconds since local midnight (may be negative or >= 86_400 per RFC 8536).
    time_seconds: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PosixTz {
    std_offset: i32,
    dst: Option<(i32, TransitionRule, TransitionRule)>,
}

impl PosixTz {
    /// The offset in seconds of a rule that has no daylight saving time.
    pub(crate) fn fixed_offset(&self) -> Option<i32> {
        self.dst.is_none().then_some(self.std_offset)
    }

    /// Parse a POSIX / RFC 8536 TZ rule string (for example
    /// `"EST5EDT,M3.2.0,M11.1.0"`, `"KST-9"`, `"<+1030>-10:30<+11>-11,M10.1.0,M4.1.0"`).
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let mut cursor = raw.trim();
        if cursor.is_empty() {
            return None;
        }
        cursor = parse_designation(cursor)?;
        let (std_offset, rest) = parse_posix_offset(cursor)?;
        cursor = rest;
        if cursor.is_empty() {
            return Some(Self { std_offset, dst: None });
        }
        cursor = parse_designation(cursor)?;
        let (dst_offset, rest) = if cursor.is_empty() || cursor.starts_with(',') {
            (std_offset.checked_add(3600)?, cursor)
        } else {
            parse_posix_offset(cursor)?
        };
        let rest = rest.strip_prefix(',')?;
        let (start_rule, rest) = parse_transition_rule(rest)?;
        let rest = rest.strip_prefix(',')?;
        let (end_rule, rest) = parse_transition_rule(rest)?;
        if !rest.is_empty() {
            return None;
        }
        Some(Self {
            std_offset,
            dst: Some((dst_offset, start_rule, end_rule)),
        })
    }

    /// Compute the UTC offset (seconds east of UTC) at `unix_secs`.
    pub(crate) fn offset_at_unix(&self, unix_secs: i64) -> i32 {
        let Some((dst_offset, start_rule, end_rule)) = self.dst else {
            return self.std_offset;
        };
        let year = match OffsetDateTime::from_unix_timestamp(unix_secs) {
            Ok(dt) => dt.year(),
            Err(_) => return self.std_offset,
        };
        // Collect transitions across [year - 1, year, year + 1] so rules whose
        // transition time wraps across Jan 1 (such as /-1 or /50) or southern
        // hemisphere rules (start > end) resolve without boundary bugs.
        let mut events: [(i64, i32); 6] = [(i64::MIN, self.std_offset); 6];
        let mut count = 0usize;
        for y in [year.saturating_sub(1), year, year.saturating_add(1)] {
            if let Some(start_utc) = rule_utc_instant(y, start_rule, self.std_offset) {
                events[count] = (start_utc, dst_offset);
                count += 1;
            }
            if let Some(end_utc) = rule_utc_instant(y, end_rule, dst_offset) {
                events[count] = (end_utc, self.std_offset);
                count += 1;
            }
        }
        let slice = &mut events[..count];
        slice.sort_unstable_by_key(|&(ts, _)| ts);
        let mut current = self.std_offset;
        for &(ts, offset_after) in slice.iter() {
            if ts <= unix_secs {
                current = offset_after;
            } else {
                break;
            }
        }
        current
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ZoneRules {
    transitions: Vec<i64>,
    type_indices: Vec<u8>,
    offsets: Vec<i32>,
    initial_offset: i32,
    footer: Option<PosixTz>,
}

impl ZoneRules {
    pub(crate) fn from_posix_only(rule: PosixTz) -> Self {
        Self {
            transitions: Vec::new(),
            type_indices: Vec::new(),
            offsets: vec![rule.std_offset],
            initial_offset: rule.std_offset,
            footer: Some(rule),
        }
    }

    /// Parse an RFC 8536 TZif v1/v2/v3/v4 binary payload.
    pub(crate) fn from_tzif(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
            return None;
        }
        let version = bytes[4];
        let v1 = parse_header(bytes, 0)?;
        if version == 0 {
            return parse_block(bytes, 44, &v1, false, None);
        }
        let v1_body_len = v1
            .timecnt
            .checked_mul(5)?
            .checked_add(v1.typecnt.checked_mul(6)?)?
            .checked_add(v1.charcnt)?
            .checked_add(v1.leapcnt.checked_mul(8)?)?
            .checked_add(v1.isstdcnt)?
            .checked_add(v1.isutcnt)?;
        let v2_offset = 44usize.checked_add(v1_body_len)?;
        if bytes.get(v2_offset..v2_offset.checked_add(4)?) != Some(b"TZif") {
            return parse_block(bytes, 44, &v1, false, None);
        }
        let v2 = parse_header(bytes, v2_offset)?;
        let v2_body_start = v2_offset.checked_add(44)?;
        let v2_body_len = v2
            .timecnt
            .checked_mul(9)?
            .checked_add(v2.typecnt.checked_mul(6)?)?
            .checked_add(v2.charcnt)?
            .checked_add(v2.leapcnt.checked_mul(12)?)?
            .checked_add(v2.isstdcnt)?
            .checked_add(v2.isutcnt)?;
        let footer_start = v2_body_start.checked_add(v2_body_len)?;
        let footer = bytes
            .get(footer_start..)
            .and_then(|tail| match std::str::from_utf8(tail) {
                Ok(text) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        PosixTz::parse(trimmed)
                    }
                }
                Err(_) => None,
            });
        parse_block(bytes, v2_body_start, &v2, true, footer)
    }

    pub(crate) fn offset_at_unix(&self, unix_secs: i64) -> i32 {
        if let Some(&last) = self.transitions.last()
            && unix_secs >= last
            && let Some(footer) = self.footer
        {
            return footer.offset_at_unix(unix_secs);
        }
        if self.transitions.is_empty() {
            return match self.footer {
                Some(footer) => footer.offset_at_unix(unix_secs),
                None => self.initial_offset,
            };
        }
        let idx = self.transitions.partition_point(|&ts| ts <= unix_secs);
        if idx == 0 {
            return self.initial_offset;
        }
        let type_idx = usize::from(self.type_indices.get(idx - 1).copied().unwrap_or(0));
        self.offsets.get(type_idx).copied().unwrap_or(self.initial_offset)
    }

    pub(crate) fn resolve_local(&self, local: PrimitiveDateTime) -> LocalTimeResolution {
        let local_as_utc = local.assume_utc().unix_timestamp();
        let before_off = self.offset_at_unix(local_as_utc.saturating_sub(86_400));
        let mid_off = self.offset_at_unix(local_as_utc);
        let after_off = self.offset_at_unix(local_as_utc.saturating_add(86_400));

        let mut candidates = [before_off, mid_off, after_off];
        candidates.sort_unstable();
        let mut unique_offsets = [0i32; 3];
        let mut unique_len = 0usize;
        for off in candidates {
            if unique_len == 0 || unique_offsets[unique_len - 1] != off {
                unique_offsets[unique_len] = off;
                unique_len += 1;
            }
        }

        let mut matches: [(i64, i32); 3] = [(0, 0); 3];
        let mut match_len = 0usize;
        for &off in &unique_offsets[..unique_len] {
            let cand_utc = local_as_utc.saturating_sub(i64::from(off));
            if self.offset_at_unix(cand_utc) == off {
                matches[match_len] = (cand_utc, off);
                match_len += 1;
            }
        }

        let matched = &mut matches[..match_len];
        matched.sort_unstable_by_key(|&(utc, _)| utc);
        match match_len {
            1 => {
                let (utc_seconds, off) = matched[0];
                LocalTimeResolution::Unique {
                    utc_seconds,
                    offset: UtcOffset::from_whole_seconds(off).unwrap_or(UtcOffset::UTC),
                }
            }
            2.. => {
                let (earliest_utc_seconds, earliest_off) = matched[0];
                let (latest_utc_seconds, latest_off) = matched[match_len - 1];
                LocalTimeResolution::Ambiguous {
                    earliest_utc_seconds,
                    earliest_offset: UtcOffset::from_whole_seconds(earliest_off).unwrap_or(UtcOffset::UTC),
                    latest_utc_seconds,
                    latest_offset: UtcOffset::from_whole_seconds(latest_off).unwrap_or(UtcOffset::UTC),
                }
            }
            0 => {
                // Spring-forward gap: wall-clock time fell in the skipped window.
                // Shift forward using the pre-transition offset (which lands at
                // the same elapsed wall duration past the transition in `after_off`).
                let shifted_utc_seconds = local_as_utc.saturating_sub(i64::from(before_off));
                LocalTimeResolution::Gap {
                    before_offset: UtcOffset::from_whole_seconds(before_off).unwrap_or(UtcOffset::UTC),
                    after_offset: UtcOffset::from_whole_seconds(after_off).unwrap_or(UtcOffset::UTC),
                    shifted_utc_seconds,
                }
            }
        }
    }
}

struct TzifHeader {
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_be_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_be_i64(bytes: &[u8], offset: usize) -> Option<i64> {
    let slice = bytes.get(offset..offset.checked_add(8)?)?;
    Some(i64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn parse_header(bytes: &[u8], start: usize) -> Option<TzifHeader> {
    Some(TzifHeader {
        isutcnt: read_be_u32(bytes, start.checked_add(20)?)? as usize,
        isstdcnt: read_be_u32(bytes, start.checked_add(24)?)? as usize,
        leapcnt: read_be_u32(bytes, start.checked_add(28)?)? as usize,
        timecnt: read_be_u32(bytes, start.checked_add(32)?)? as usize,
        typecnt: read_be_u32(bytes, start.checked_add(36)?)? as usize,
        charcnt: read_be_u32(bytes, start.checked_add(40)?)? as usize,
    })
}

fn parse_block(
    bytes: &[u8],
    body_start: usize,
    header: &TzifHeader,
    is_64bit: bool,
    footer: Option<PosixTz>,
) -> Option<ZoneRules> {
    if header.typecnt == 0 {
        return None;
    }
    let time_size = if is_64bit { 8 } else { 4 };
    let times_len = header.timecnt.checked_mul(time_size)?;
    let idx_start = body_start.checked_add(times_len)?;
    let types_start = idx_start.checked_add(header.timecnt)?;
    let types_end = types_start.checked_add(header.typecnt.checked_mul(6)?)?;
    if types_end > bytes.len() {
        return None;
    }

    let mut transitions = Vec::with_capacity(header.timecnt);
    for i in 0..header.timecnt {
        let pos = body_start + i * time_size;
        let ts = if is_64bit {
            read_be_i64(bytes, pos)?
        } else {
            i64::from(read_be_i32(bytes, pos)?)
        };
        transitions.push(ts);
    }

    let type_indices = bytes.get(idx_start..idx_start + header.timecnt)?.to_vec();
    let mut offsets = Vec::with_capacity(header.typecnt);
    let mut initial_offset = None;
    for i in 0..header.typecnt {
        let pos = types_start + i * 6;
        let utoff = read_be_i32(bytes, pos)?;
        let isdst = bytes.get(pos + 4).copied().unwrap_or(0);
        if initial_offset.is_none() && isdst == 0 {
            initial_offset = Some(utoff);
        }
        offsets.push(utoff);
    }
    let initial_offset = initial_offset.or_else(|| offsets.first().copied()).unwrap_or(0);
    Some(ZoneRules {
        transitions,
        type_indices,
        offsets,
        initial_offset,
        footer,
    })
}

fn parse_designation(s: &str) -> Option<&str> {
    if let Some(after_open) = s.strip_prefix('<') {
        let close = after_open.find('>')?;
        if close < 3 {
            return None;
        }
        return after_open.get(close + 1..);
    }
    let end = s.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    if end < 3 {
        return None;
    }
    s.get(end..)
}

/// Parse a POSIX offset (`[+-]hh[:mm[:ss]]`) where POSIX `+` is west of UTC
/// and `-` is east of UTC, returning seconds east of UTC.
fn parse_posix_offset(s: &str) -> Option<(i32, &str)> {
    let (west_sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1i32, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1i32, r)
    } else {
        (1i32, s)
    };
    let (mag, rest) = parse_hms_unsigned(rest, 24)?;
    let east_seconds = (-west_sign).checked_mul(mag)?;
    Some((east_seconds, rest))
}

fn parse_signed_hms(s: &str) -> Option<(i64, &str)> {
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (-1i64, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (1i64, r)
    } else {
        (1i64, s)
    };
    let (mag, rest) = parse_hms_unsigned(rest, 167)?;
    Some((sign.checked_mul(i64::from(mag))?, rest))
}

fn parse_hms_unsigned(s: &str, max_hours: u32) -> Option<(i32, &str)> {
    let (hours, mut rest) = parse_u32_prefix(s)?;
    if hours > max_hours {
        return None;
    }
    let Ok(hours_i32) = i32::try_from(hours) else {
        return None;
    };
    let mut total = hours_i32.checked_mul(3600)?;
    if let Some(after_colon) = rest.strip_prefix(':') {
        let (mins, r) = parse_u32_prefix(after_colon)?;
        if mins >= 60 {
            return None;
        }
        let Ok(mins_i32) = i32::try_from(mins) else {
            return None;
        };
        total = total.checked_add(mins_i32.checked_mul(60)?)?;
        rest = r;
        if let Some(after_second) = rest.strip_prefix(':') {
            let (secs, r2) = parse_u32_prefix(after_second)?;
            if secs >= 60 {
                return None;
            }
            let Ok(secs_i32) = i32::try_from(secs) else {
                return None;
            };
            total = total.checked_add(secs_i32)?;
            rest = r2;
        }
    }
    let Ok(max_hours_i32) = i32::try_from(max_hours) else {
        return None;
    };
    let max_total = max_hours_i32.checked_mul(3600)?;
    if total > max_total {
        return None;
    }
    Some((total, rest))
}

fn parse_u32_prefix(s: &str) -> Option<(u32, &str)> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let Ok(val) = s.get(..digits)?.parse::<u32>() else {
        return None;
    };
    Some((val, s.get(digits..)?))
}

fn parse_transition_rule(s: &str) -> Option<(TransitionRule, &str)> {
    let (date, rest) = if let Some(after_m) = s.strip_prefix('M') {
        let (m, r) = parse_u32_prefix(after_m)?;
        let r = r.strip_prefix('.')?;
        let (n, r) = parse_u32_prefix(r)?;
        let r = r.strip_prefix('.')?;
        let (d, r) = parse_u32_prefix(r)?;
        if !(1..=12).contains(&m) || !(1..=5).contains(&n) || d > 6 {
            return None;
        }
        (
            TransitionDate::MonthWeekDay {
                month: m as u8,
                week: n as u8,
                weekday: d as u8,
            },
            r,
        )
    } else if let Some(after_j) = s.strip_prefix('J') {
        let (day, r) = parse_u32_prefix(after_j)?;
        if !(1..=365).contains(&day) {
            return None;
        }
        (TransitionDate::JulianNoLeap(day as u16), r)
    } else {
        let (day, r) = parse_u32_prefix(s)?;
        if day > 365 {
            return None;
        }
        (TransitionDate::ZeroBasedDay(day as u16), r)
    };

    let (time_seconds, rest) = if let Some(after_slash) = rest.strip_prefix('/') {
        parse_signed_hms(after_slash)?
    } else {
        (7200, rest)
    };
    Some((TransitionRule { date, time_seconds }, rest))
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn rule_utc_instant(year: i32, rule: TransitionRule, active_offset_before: i32) -> Option<i64> {
    let date = match rule.date {
        TransitionDate::MonthWeekDay { month, week, weekday } => {
            let Ok(month_enum) = Month::try_from(month) else {
                return None;
            };
            let Ok(first) = Date::from_calendar_date(year, month_enum, 1) else {
                return None;
            };
            let first_wd = first.weekday().number_days_from_sunday();
            let diff = (weekday + 7 - first_wd) % 7;
            let mut day = 1 + diff + (week - 1) * 7;
            let max_day = days_in_month(year, month);
            if day > max_day {
                day -= 7;
            }
            match Date::from_calendar_date(year, month_enum, day) {
                Ok(d) => d,
                Err(_) => return None,
            }
        }
        TransitionDate::JulianNoLeap(j) => {
            let ordinal = if is_leap_year(year) && j >= 60 { j + 1 } else { j };
            match Date::from_ordinal_date(year, ordinal) {
                Ok(d) => d,
                Err(_) => return None,
            }
        }
        TransitionDate::ZeroBasedDay(n) => match Date::from_ordinal_date(year, n + 1) {
            Ok(d) => d,
            Err(_) => return None,
        },
    };
    let midnight_utc = date.midnight().assume_utc().unix_timestamp();
    Some(midnight_utc + rule.time_seconds - i64::from(active_offset_before))
}

static ZONE_CACHE: OnceLock<RwLock<HashMap<&'static str, Arc<ZoneRules>>>> = OnceLock::new();

fn zone_cache() -> &'static RwLock<HashMap<&'static str, Arc<ZoneRules>>> {
    ZONE_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn read_system_tzif(canonical_name: &str) -> Option<ZoneRules> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3);
    if let Ok(tzdir) = std::env::var("TZDIR")
        && !tzdir.trim().is_empty()
    {
        candidates.push(PathBuf::from(tzdir.trim()).join(canonical_name));
    }
    candidates.push(PathBuf::from("/usr/share/zoneinfo").join(canonical_name));
    candidates.push(PathBuf::from("/var/db/timezone/zoneinfo").join(canonical_name));

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path)
            && let Some(rules) = ZoneRules::from_tzif(&bytes)
        {
            return Some(rules);
        }
    }
    None
}

/// Load and cache [`ZoneRules`] for `canonical_name`, preferring on-disk TZif
/// files when present and falling back to the embedded POSIX rule table.
pub(crate) fn rules_for(canonical_name: &'static str, embedded_posix: &'static str) -> Arc<ZoneRules> {
    if let Ok(guard) = zone_cache().read()
        && let Some(cached) = guard.get(canonical_name)
    {
        return Arc::clone(cached);
    }
    let built = Arc::new(read_system_tzif(canonical_name).unwrap_or_else(|| {
        let posix = PosixTz::parse(embedded_posix).unwrap_or(PosixTz {
            std_offset: 0,
            dst: None,
        });
        ZoneRules::from_posix_only(posix)
    }));
    if let Ok(mut guard) = zone_cache().write() {
        guard.insert(canonical_name, Arc::clone(&built));
    }
    built
}
