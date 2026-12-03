//! GFM Markdown table parser, numeric cell normalizer, and column-role analyzer.
//!
//! Parses bounded GFM tables without panicking on malformed or adversarial input,
//! normalizes numeric cells into [`Dimension`]-tagged values while preserving
//! written figures, and separates summary rows and column roles for planning.

use crate::chart::model::Dimension;
pub use crate::chart::model::{
    ColumnAlign, ColumnAnalysis, ColumnRole, NumberCell, ParsedCell, ParsedTable, RawCell, TableAnalysis,
};

/// Maximum byte size of a single Markdown table source accepted for parsing.
pub const MAX_TABLE_BYTES: usize = 16 * 1024;
/// Maximum number of data rows accepted in one Markdown table.
pub const MAX_TABLE_ROWS: usize = 64;
/// Maximum number of columns accepted in one Markdown table.
pub const MAX_TABLE_COLUMNS: usize = 12;

const MIN_TABLE_COLUMNS: usize = 2;
const MAX_INLINE_DEPTH: usize = 8;

const MISSING_LIST: &str = "-|--|---|–|—|−|n/a|na|none|null|nil|tbd";
const SUMMARY_LIST: &str = "total|totals|grand total|subtotal|sub-total|sum|average|avg|mean|overall|합계|총계|소계|총합|평균|전체 합계|전체 평균";
const INDEX_HEADER_LIST: &str = "#|no|no.|idx|index|rank|id|순번|순위|번호";
const SEQ_HEADER_LIST: &str = "year|month|date|day|week|quarter|time|step|epoch|round|iteration|iter|phase|stage|run|version|release|연도|월|일|주차|분기|시간|단계|회차|버전";
const SEQ_TOKEN_LIST: &str = "jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec|q1|q2|q3|q4";
const COUNT_WORD_LIST: &str = "건|개|회|명|줄|행|items|files|lines|calls|runs|tests|pts";

fn in_pipe_list(list: &str, needle: &str) -> bool {
    !needle.is_empty() && list.split('|').any(|item| item == needle)
}

impl RawCell {
    pub fn from_raw(raw: impl Into<String>) -> Self {
        let raw = raw.into();
        let (text, emphasis) = strip_inline_marks(&raw);
        Self { raw, text, emphasis }
    }
}

/// Parse contiguous GFM Markdown table lines into a [`ParsedTable`].
pub fn parse_table(lines: &[&str]) -> Option<ParsedTable> {
    if lines.len() < 3 || lines.len() > MAX_TABLE_ROWS + 2 {
        return None;
    }
    let mut total_bytes = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        total_bytes = total_bytes
            .saturating_add(usize::from(idx > 0))
            .saturating_add(line.len());
        if total_bytes > MAX_TABLE_BYTES || line.chars().any(char::is_control) {
            return None;
        }
    }

    let header_raw = split_table_row(lines.first()?)?;
    let col_count = header_raw.len();
    if !(MIN_TABLE_COLUMNS..=MAX_TABLE_COLUMNS).contains(&col_count) {
        return None;
    }

    let delim_raw = split_table_row(lines.get(1)?)?;
    if delim_raw.len() != col_count {
        return None;
    }
    let mut alignments = Vec::with_capacity(col_count);
    for cell in &delim_raw {
        alignments.push(parse_delimiter_cell(cell)?);
    }

    let data_lines = lines.get(2..)?;
    if data_lines.is_empty() || data_lines.len() > MAX_TABLE_ROWS {
        return None;
    }

    let headers = header_raw.into_iter().map(RawCell::from_raw).collect();
    let mut rows = Vec::with_capacity(data_lines.len());
    for line in data_lines {
        let raw_cells = split_table_row(line)?;
        if raw_cells.len() != col_count {
            return None;
        }
        rows.push(raw_cells.into_iter().map(RawCell::from_raw).collect());
    }
    Some(ParsedTable {
        headers,
        alignments,
        rows,
    })
}

fn split_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut cells: Vec<String> = Vec::new();
    let mut current = String::new();
    let (mut first_was_pipe, mut last_was_pipe) = (false, false);
    let (mut pipe_count, mut index) = (0usize, 0usize);

    while index < trimmed.len() {
        let rest = trimmed.get(index..)?;
        if rest.starts_with("\\|") {
            current.push('|');
            last_was_pipe = false;
            index += 2;
        } else if rest.starts_with('\\')
            && let Some(escaped) = rest.get(1..).and_then(|after| after.chars().next())
            && matches!(escaped, '\\' | '`' | '*' | '_' | '~' | '[' | ']')
        {
            current.push('\\');
            current.push(escaped);
            last_was_pipe = false;
            index += 1 + escaped.len_utf8();
        } else if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|byte| *byte == b'`').count();
            let fence = rest.get(..ticks)?;
            let after_open = rest.get(ticks..)?;
            if let Some(close_rel) = find_closing_backticks(after_open, ticks) {
                current.push_str(fence);
                push_unescaping_pipes(&mut current, after_open.get(..close_rel)?);
                current.push_str(fence);
                index += ticks + close_rel + ticks;
            } else {
                current.push_str(fence);
                index += ticks;
            }
            last_was_pipe = false;
        } else if rest.starts_with('|') {
            first_was_pipe |= index == 0;
            cells.push(std::mem::take(&mut current));
            pipe_count += 1;
            index += 1;
            last_was_pipe = index == trimmed.len();
        } else {
            let ch = rest.chars().next()?;
            current.push(ch);
            last_was_pipe = false;
            index += ch.len_utf8();
        }
    }

    cells.push(current);
    if pipe_count == 0 {
        return None;
    }
    let start = usize::from(first_was_pipe);
    let end = if last_was_pipe && cells.len() > start {
        cells.len() - 1
    } else {
        cells.len()
    };
    let slice = cells.get(start..end)?;
    (!slice.is_empty()).then(|| slice.iter().map(|cell| cell.trim().to_string()).collect())
}

fn find_closing_backticks(text: &str, ticks: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes.get(idx) == Some(&b'`') {
            let run = bytes.get(idx..)?.iter().take_while(|byte| **byte == b'`').count();
            if run == ticks {
                return Some(idx);
            }
            idx += run;
        } else {
            idx += 1;
        }
    }
    None
}

fn push_unescaping_pipes(out: &mut String, body: &str) {
    for (idx, part) in body.split("\\|").enumerate() {
        if idx > 0 {
            out.push('|');
        }
        out.push_str(part);
    }
}

fn parse_delimiter_cell(raw: &str) -> Option<ColumnAlign> {
    let trimmed = raw.trim();
    let left = trimmed.starts_with(':');
    let right = trimmed.ends_with(':') && trimmed.len() > usize::from(left);
    let dashes = trimmed.get(usize::from(left)..trimmed.len().saturating_sub(usize::from(right)))?;
    if dashes.is_empty() || !dashes.bytes().all(|byte| byte == b'-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => ColumnAlign::Center,
        (false, true) => ColumnAlign::Right,
        (true, false) | (false, false) => ColumnAlign::Left,
    })
}

/// Strip inline Markdown decorations and return `(cleaned_text, has_bold_emphasis)`.
pub fn strip_inline_marks(raw: &str) -> (String, bool) {
    strip_inline_inner(raw.trim(), 0)
}

fn strip_inline_inner(text: &str, depth: usize) -> (String, bool) {
    if depth > MAX_INLINE_DEPTH {
        return (text.to_string(), false);
    }
    let mut out = String::with_capacity(text.len());
    let mut emphasis = false;
    let mut rest = text;
    let mut prev: Option<char> = None;

    while let Some(ch) = rest.chars().next() {
        if rest.starts_with('\\')
            && let Some(escaped) = rest.get(1..).and_then(|after| after.chars().next())
            && matches!(escaped, '\\' | '|' | '`' | '*' | '_' | '~' | '[' | ']')
        {
            out.push(escaped);
            prev = Some(escaped);
            rest = &rest[1 + escaped.len_utf8()..];
        } else if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|byte| *byte == b'`').count();
            if let Some(after_open) = rest.get(ticks..)
                && let Some(close_rel) = find_closing_backticks(after_open, ticks)
                && let Some(code) = after_open.get(..close_rel)
            {
                out.push_str(code);
                rest = &after_open[close_rel + ticks..];
            } else if let Some(fence) = rest.get(..ticks) {
                out.push_str(fence);
                rest = &rest[ticks..];
            }
            prev = Some('`');
        } else if let Some((marker, is_bold, word_bounded)) = opening_emphasis(rest, prev)
            && let Some(after_open) = rest.get(marker.len()..)
            && let Some(close_rel) = find_closing_emphasis(after_open, marker, word_bounded)
            && let Some(inner_slice) = after_open.get(..close_rel)
        {
            let (cleaned_inner, inner_bold) = strip_inline_inner(inner_slice, depth + 1);
            out.push_str(&cleaned_inner);
            emphasis |= is_bold || inner_bold;
            prev = marker.chars().last();
            rest = &after_open[close_rel + marker.len()..];
        } else if rest.starts_with('[')
            && let Some((label, consumed)) = parse_inline_link(rest)
        {
            let (cleaned_label, label_bold) = strip_inline_inner(label, depth + 1);
            out.push_str(&cleaned_label);
            emphasis |= label_bold;
            prev = Some(')');
            rest = &rest[consumed..];
        } else {
            out.push(ch);
            prev = Some(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    (out, emphasis)
}

fn opening_emphasis(rest: &str, prev: Option<char>) -> Option<(&'static str, bool, bool)> {
    let word_start = !prev.is_some_and(char::is_alphanumeric);
    for (marker, bold, bounded) in [
        ("***", true, false),
        ("**", true, false),
        ("__", true, true),
        ("~~", false, false),
        ("*", false, false),
        ("_", false, true),
    ] {
        if rest.starts_with(marker) && (!bounded || word_start) {
            return Some((marker, bold, bounded));
        }
    }
    None
}

fn find_closing_emphasis(after_open: &str, marker: &str, word_bounded: bool) -> Option<usize> {
    if marker.len() == 1 && after_open.chars().next()?.is_whitespace() {
        return None;
    }
    let mut search_from = 0usize;
    while search_from <= after_open.len() {
        let pos = search_from + after_open.get(search_from..)?.find(marker)?;
        if pos > 0 {
            let inner = after_open.get(..pos)?;
            let after_close = after_open.get(pos + marker.len()..).and_then(|rem| rem.chars().next());
            let flank_ok = marker.len() > 1 || !inner.chars().last().is_some_and(char::is_whitespace);
            let word_ok = !word_bounded || !after_close.is_some_and(char::is_alphanumeric);
            if flank_ok && word_ok {
                return Some(pos);
            }
        }
        search_from = pos + marker.len();
    }
    None
}

fn parse_inline_link(rest: &str) -> Option<(&str, usize)> {
    let after_open = rest.strip_prefix('[')?;
    let bracket_end = after_open.find("](")?;
    let label = after_open.get(..bracket_end)?;
    let paren_end = after_open.get(bracket_end + 2..)?.find(')')?;
    (!label.is_empty()).then_some((label, 1 + bracket_end + 2 + paren_end + 1))
}

/// Parse one raw Markdown cell into a [`ParsedCell`].
pub fn parse_cell(raw: &str) -> ParsedCell {
    let (cleaned, emphasis) = strip_inline_marks(raw);
    let text = cleaned.trim().to_string();
    if text.is_empty() || in_pipe_list(MISSING_LIST, &text.to_ascii_lowercase()) {
        return ParsedCell::Missing { text };
    }
    if let Some(number) = parse_figure(&text, &text, emphasis) {
        return ParsedCell::Number(number);
    }
    if let Some(primary) = strip_trailing_parenthetical(&text)
        && let Some(number) = parse_figure(primary, &text, emphasis)
    {
        return ParsedCell::Number(number);
    }
    ParsedCell::Text { text, emphasis }
}

fn strip_trailing_parenthetical(text: &str) -> Option<&str> {
    let trimmed = text.trim_end();
    let open = trimmed.strip_suffix(')')?.rfind('(')?;
    let before = trimmed.get(..open)?.trim_end();
    (!before.is_empty() && open > 0).then_some(before)
}

fn parse_figure(candidate: &str, full_text: &str, emphasis: bool) -> Option<NumberCell> {
    let figure = candidate.trim();
    if figure.is_empty() {
        return None;
    }
    let (approx, after_approx) = strip_approx_prefix(figure);
    let (mut signed, mut negative, mut rest) = strip_sign_prefix(after_approx);
    let (leading_currency, after_currency) = strip_leading_currency(rest);
    rest = after_currency;
    if !signed {
        let (sign_after, neg_after, rem) = strip_sign_prefix(rest);
        if sign_after {
            signed = true;
            negative = neg_after;
            rest = rem;
        }
    }

    if !signed
        && leading_currency.is_none()
        && let Some((value, ratio)) = parse_score_ratio(rest)
    {
        return Some(NumberCell {
            value,
            dim: Dimension::Score,
            unit: String::new(),
            signed: false,
            approx,
            emphasis,
            figure: figure.to_string(),
            text: full_text.to_string(),
            score_ratio: Some(ratio),
        });
    }

    let (magnitude, after_number) = take_number_prefix(rest)?;
    let (dim, unit, scaled) = classify_suffix(leading_currency, magnitude, after_number)?;
    let value = if negative { -scaled } else { scaled };
    value.is_finite().then(|| NumberCell {
        value,
        dim,
        unit,
        signed,
        approx,
        emphasis,
        figure: figure.to_string(),
        text: full_text.to_string(),
        score_ratio: None,
    })
}

fn strip_approx_prefix(input: &str) -> (bool, &str) {
    for prefix in ["<=", ">=", "≤", "≥", "~", "≈", "∼", "<", ">"] {
        if let Some(rest) = input.strip_prefix(prefix) {
            return (true, rest.trim_start());
        }
    }
    (false, input)
}

fn strip_sign_prefix(input: &str) -> (bool, bool, &str) {
    if let Some(rest) = input.strip_prefix('+') {
        (true, false, rest.trim_start())
    } else if let Some(rest) = input.strip_prefix('-').or_else(|| input.strip_prefix('−')) {
        (true, true, rest.trim_start())
    } else {
        (false, false, input)
    }
}

fn strip_leading_currency(input: &str) -> (Option<&'static str>, &str) {
    for (prefix, symbol) in [
        ("USD", "$"),
        ("KRW", "₩"),
        ("EUR", "€"),
        ("GBP", "£"),
        ("JPY", "¥"),
        ("US$", "$"),
        ("$", "$"),
        ("₩", "₩"),
        ("€", "€"),
        ("£", "£"),
        ("¥", "¥"),
    ] {
        if let Some(rest) = input.strip_prefix(prefix) {
            let clean = !prefix.bytes().all(|b| b.is_ascii_alphabetic())
                || rest
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_whitespace() || ch.is_ascii_digit() || matches!(ch, '+' | '-' | '−'));
            if clean {
                return (Some(symbol), rest.trim_start());
            }
        }
    }
    (None, input)
}

fn parse_score_ratio(input: &str) -> Option<(f64, f64)> {
    let (left, right) = input.split_once('/')?;
    if right.contains('/') {
        return None;
    }
    let (num, num_rem) = take_number_prefix(left.trim())?;
    let (den, den_rem) = take_number_prefix(right.trim())?;
    if !num_rem.trim().is_empty() || !den_rem.trim().is_empty() || den <= 0.0 || num < 0.0 || num > den {
        return None;
    }
    let (ratio, percent) = (num / den, (num * 100.0) / den);
    (ratio.is_finite() && percent.is_finite()).then_some((percent, ratio))
}

fn take_number_prefix(input: &str) -> Option<(f64, &str)> {
    let mut clean = String::new();
    let mut rest = input;
    let first_digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if !first_digits.is_empty() {
        clean.push_str(&first_digits);
        rest = rest.get(first_digits.len()..)?;
        if (1..=3).contains(&first_digits.len()) {
            while let Some((group, after_group)) = take_thousand_group(rest) {
                clean.push_str(group);
                rest = after_group;
            }
        }
    } else if !rest.starts_with('.') {
        return None;
    }

    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac: String = after_dot.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if frac.is_empty() {
            return None;
        }
        if clean.is_empty() {
            clean.push('0');
        }
        clean.push('.');
        clean.push_str(&frac);
        rest = after_dot.get(frac.len()..)?;
    }

    if let Some((exp_str, after_exp)) = take_exponent(rest) {
        clean.push_str(exp_str);
        rest = after_exp;
    }
    if rest.starts_with('.') || rest.starts_with(',') {
        return None;
    }
    match clean.parse::<f64>() {
        Ok(value) if value.is_finite() => Some((value, rest)),
        _ => None,
    }
}

fn take_thousand_group(rest: &str) -> Option<(&str, &str)> {
    let sep_len = if rest.starts_with(',') || rest.starts_with(' ') {
        1
    } else if rest.starts_with('\u{00a0}') {
        '\u{00a0}'.len_utf8()
    } else if rest.starts_with('\u{202f}') {
        '\u{202f}'.len_utf8()
    } else {
        return None;
    };
    let after_sep = rest.get(sep_len..)?;
    let group = after_sep.get(..3)?;
    let tail = after_sep.get(3..)?;
    if !group.bytes().all(|b| b.is_ascii_digit())
        || tail.chars().next().is_some_and(|ch| ch.is_ascii_digit() || ch == '/')
    {
        return None;
    }
    Some((group, tail))
}

fn take_exponent(rest: &str) -> Option<(&str, &str)> {
    let after_e = rest.strip_prefix('e').or_else(|| rest.strip_prefix('E'))?;
    let sign_len = usize::from(after_e.starts_with('+') || after_e.starts_with('-'));
    let digit_count = after_e
        .get(sign_len..)?
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    let total_len = 1 + sign_len + digit_count;
    let tail = rest.get(total_len..)?;
    (digit_count > 0 && !tail.chars().next().is_some_and(char::is_alphabetic)).then_some((rest.get(..total_len)?, tail))
}

fn classify_suffix(
    leading_currency: Option<&'static str>,
    magnitude: f64,
    after_number: &str,
) -> Option<(Dimension, String, f64)> {
    let suffix = after_number.trim();
    if let Some(currency) = leading_currency {
        let cur = currency.to_string();
        return match suffix {
            "" => Some((Dimension::Currency, cur, magnitude)),
            "k" | "K" => Some((Dimension::Currency, cur, magnitude * 1_000.0)),
            "M" => Some((Dimension::Currency, cur, magnitude * 1_000_000.0)),
            "B" => Some((Dimension::Currency, cur, magnitude * 1_000_000_000.0)),
            "T" => Some((Dimension::Currency, cur, magnitude * 1_000_000_000_000.0)),
            _ if suffix.starts_with('/') && suffix.len() <= 8 => {
                Some((Dimension::Rate, format!("{currency}{suffix}"), magnitude))
            }
            _ => None,
        };
    }
    if suffix.is_empty() {
        return Some((Dimension::Count, String::new(), magnitude));
    }
    let (scaled_mag, unit_str) = split_compact_magnitude(magnitude, after_number);
    if unit_str.is_empty() {
        return Some((Dimension::Count, String::new(), scaled_mag));
    }

    let direct = match unit_str {
        "%" | "pct" => Some((Dimension::Percent, "%")),
        "pp" | "%p" => Some((Dimension::Percent, "pp")),
        "x" | "×" => Some((Dimension::Rate, "x")),
        "$" | "USD" | "달러" => Some((Dimension::Currency, "$")),
        "₩" | "KRW" | "원" => Some((Dimension::Currency, "₩")),
        "€" | "EUR" => Some((Dimension::Currency, "€")),
        "£" | "GBP" => Some((Dimension::Currency, "£")),
        "¥" | "JPY" | "엔" => Some((Dimension::Currency, "¥")),
        _ => None,
    };
    if let Some((dim, sym)) = direct {
        return Some((dim, sym.to_string(), scaled_mag));
    }
    if let Some(rate_unit) = parse_rate_unit(unit_str) {
        return Some((Dimension::Rate, rate_unit, scaled_mag));
    }
    if let Some(bytes) = scale_bytes(scaled_mag, unit_str) {
        return Some((Dimension::Bytes, "B".to_string(), bytes));
    }
    if let Some(seconds) = parse_duration_seconds(scaled_mag, unit_str) {
        return Some((Dimension::Duration, "s".to_string(), seconds));
    }
    in_pipe_list(COUNT_WORD_LIST, &unit_str.to_ascii_lowercase())
        .then(|| (Dimension::Count, unit_str.to_string(), scaled_mag))
}

fn split_compact_magnitude(magnitude: f64, after_number: &str) -> (f64, &str) {
    if let Some(rest) = after_number
        .strip_prefix('k')
        .or_else(|| after_number.strip_prefix('K'))
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return (magnitude * 1_000.0, rest.trim());
    }
    if let Some(rest) = after_number.strip_prefix('M')
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return (magnitude * 1_000_000.0, rest.trim());
    }
    (magnitude, after_number.trim())
}

fn parse_rate_unit(unit: &str) -> Option<String> {
    let lower = unit.to_ascii_lowercase();
    if in_pipe_list("fps|rps|qps|tps|ops|iops|bps|kbps|mbps|gbps", &lower) {
        return Some(unit.to_string());
    }
    match lower.as_str() {
        "/s" | "/sec" => return Some("/s".to_string()),
        "/m" | "/min" => return Some("/min".to_string()),
        "/h" | "/hr" => return Some("/h".to_string()),
        _ => {}
    }
    let (lhs, rhs) = unit.split_once('/')?;
    if lhs.is_empty() || rhs.contains('/') || !lhs.chars().all(|c| c.is_alphabetic() || c == '_' || c == '-') {
        return None;
    }
    let canonical_rhs = match rhs.to_ascii_lowercase().as_str() {
        "s" | "sec" | "second" => "s",
        "ms" => "ms",
        "m" | "min" | "minute" => "min",
        "h" | "hr" | "hour" => "h",
        _ => return None,
    };
    Some(format!("{lhs}/{canonical_rhs}"))
}

fn scale_bytes(value: f64, unit: &str) -> Option<f64> {
    if unit == "B" {
        return Some(value);
    }
    let factor = match unit.to_ascii_lowercase().as_str() {
        "byte" | "bytes" => 1.0,
        "kb" => 1_000.0,
        "kib" => 1_024.0,
        "mb" => 1_000_000.0,
        "mib" => 1_048_576.0,
        "gb" => 1_000_000_000.0,
        "gib" => 1_073_741_824.0,
        "tb" => 1_000_000_000_000.0,
        "tib" => 1_099_511_627_776.0,
        "pb" => 1_000_000_000_000_000.0,
        "pib" => 1_125_899_906_842_624.0,
        _ => return None,
    };
    Some(value * factor)
}

fn parse_duration_seconds(value: f64, unit: &str) -> Option<f64> {
    let (first_secs, rest) = take_duration_unit(value, unit)?;
    let rem = rest.trim();
    if rem.is_empty() {
        return Some(first_secs);
    }
    let (second_mag, after_second) = take_number_prefix(rem)?;
    let (second_secs, trailing) = take_duration_unit(second_mag, after_second.trim())?;
    trailing.trim().is_empty().then_some(first_secs + second_secs)
}

fn take_duration_unit(value: f64, text: &str) -> Option<(f64, &str)> {
    let unit_len: usize = text
        .chars()
        .take_while(|ch| ch.is_alphabetic())
        .map(char::len_utf8)
        .sum();
    let word = text.get(..unit_len).filter(|w| !w.is_empty())?;
    let rest = text.get(unit_len..)?;
    let seconds = match word {
        "ns" | "NS" => value / 1_000_000_000.0,
        "us" | "US" | "µs" | "μs" => value / 1_000_000.0,
        "ms" | "MS" => value / 1_000.0,
        "s" | "S" | "초" => value,
        "m" | "분" => value * 60.0,
        "h" | "H" | "시간" => value * 3_600.0,
        "d" | "D" => value * 86_400.0,
        _ => match word.to_ascii_lowercase().as_str() {
            "nsec" | "nanosecond" | "nanoseconds" => value / 1_000_000_000.0,
            "usec" | "microsecond" | "microseconds" => value / 1_000_000.0,
            "msec" | "millisecond" | "milliseconds" => value / 1_000.0,
            "sec" | "secs" | "second" | "seconds" => value,
            "min" | "mins" | "minute" | "minutes" => value * 60.0,
            "hr" | "hrs" | "hour" | "hours" => value * 3_600.0,
            "day" | "days" => value * 86_400.0,
            _ => return None,
        },
    };
    Some((seconds, rest))
}

struct ColScan<'a> {
    cells: &'a [Vec<ParsedCell>],
    active_rows: &'a [usize],
    index: usize,
    is_key_slot: bool,
    has_later_text: bool,
}

/// Classify rows and columns of `table` into data vs summary rows and column roles.
pub fn analyze_table(table: &ParsedTable) -> TableAnalysis {
    let col_count = table.column_count();
    let cells: Vec<Vec<ParsedCell>> = table
        .rows
        .iter()
        .map(|row| row.iter().map(|cell| parse_cell(&cell.raw)).collect())
        .collect();

    let (mut rows, mut totals) = (Vec::with_capacity(table.rows.len()), Vec::new());
    for (row_idx, row) in table.rows.iter().enumerate() {
        if is_summary_row(row) {
            totals.push(row_idx);
        } else {
            rows.push(row_idx);
        }
    }

    let mut columns: Vec<ColumnAnalysis> = Vec::with_capacity(col_count);
    for col in 0..col_count {
        let name = table.headers.get(col).map_or_else(String::new, |h| h.text.clone());
        let align = table.alignments.get(col).copied().unwrap_or(ColumnAlign::Left);
        let scan = ColScan {
            cells: &cells,
            active_rows: &rows,
            index: col,
            is_key_slot: col == 0 || columns.iter().all(|prev| prev.role == ColumnRole::Index),
            has_later_text: ((col + 1)..col_count).any(|later| column_is_text_like(&cells, &rows, later)),
        };
        columns.push(analyze_column(name, align, &scan));
    }

    let label_column = columns
        .iter()
        .position(|col| matches!(col.role, ColumnRole::Label | ColumnRole::Sequence));
    let measure_columns = columns
        .iter()
        .filter(|col| col.role == ColumnRole::Measure)
        .map(|col| col.index)
        .collect();
    let any_mixed_column = columns.iter().any(|col| col.role == ColumnRole::Measure && col.mixed);

    TableAnalysis {
        cells,
        columns,
        rows,
        totals,
        label_column,
        measure_columns,
        any_mixed_column,
    }
}

fn is_summary_row(row: &[RawCell]) -> bool {
    for cell in row.iter().take(2) {
        let cleaned = cell
            .text
            .trim()
            .trim_matches(|ch: char| matches!(ch, ':' | '.' | '*' | '-'))
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        if in_pipe_list(SUMMARY_LIST, &cleaned.to_ascii_lowercase()) {
            return true;
        }
        if !cleaned.chars().all(|ch| ch.is_ascii_digit() || ch == '#') {
            return false;
        }
    }
    false
}

fn column_is_text_like(cells: &[Vec<ParsedCell>], active_rows: &[usize], col: usize) -> bool {
    let (mut text_count, mut num_count) = (0usize, 0usize);
    for &row_idx in active_rows {
        match cells.get(row_idx).and_then(|row| row.get(col)) {
            Some(ParsedCell::Text { .. }) => text_count += 1,
            Some(ParsedCell::Number(_)) => num_count += 1,
            _ => {}
        }
    }
    text_count > num_count
}

fn analyze_column(name: String, align: ColumnAlign, scan: &ColScan<'_>) -> ColumnAnalysis {
    let (mut numeric_count, mut text_count, mut missing_count) = (0usize, 0usize, 0usize);
    let mut first_signature: Option<(Dimension, String)> = None;
    let (mut mixed, mut has_signed, mut has_negative) = (false, false, false);

    for &row_idx in scan.active_rows {
        let Some(cell) = scan.cells.get(row_idx).and_then(|row| row.get(scan.index)) else {
            continue;
        };
        match cell {
            ParsedCell::Number(num) => {
                numeric_count += 1;
                has_signed |= num.signed || num.value < 0.0;
                has_negative |= num.value < 0.0;
                match &first_signature {
                    None => first_signature = Some((num.dim, num.unit.clone())),
                    Some((dim, unit)) if *dim != num.dim || unit != &num.unit => mixed = true,
                    Some(_) => {}
                }
            }
            ParsedCell::Text { .. } => text_count += 1,
            ParsedCell::Missing { .. } => missing_count += 1,
        }
    }

    let role = if scan.is_key_slot && is_index_column(&name, scan) {
        ColumnRole::Index
    } else if scan.is_key_slot && is_sequence_column(&name, scan) {
        ColumnRole::Sequence
    } else if numeric_count > 0 && (text_count == 0 || numeric_count > text_count) {
        ColumnRole::Measure
    } else {
        ColumnRole::Label
    };
    let (dim, unit) = match first_signature {
        Some((dim, unit)) if !mixed => (Some(dim), unit),
        _ => (None, String::new()),
    };

    ColumnAnalysis {
        index: scan.index,
        name,
        align,
        role,
        dim,
        unit,
        mixed,
        has_signed,
        has_negative,
        numeric_count,
        missing_count,
    }
}

fn is_index_column(header: &str, scan: &ColScan<'_>) -> bool {
    if scan.active_rows.len() < 2 {
        return false;
    }
    let header_is_index = in_pipe_list(INDEX_HEADER_LIST, &header.trim().to_ascii_lowercase());
    if !header_is_index && !(scan.index == 0 && header.trim().is_empty() && scan.has_later_text) {
        return false;
    }
    let mut expected: Option<i64> = None;
    for &row_idx in scan.active_rows {
        let Some(cell) = scan.cells.get(row_idx).and_then(|row| row.get(scan.index)) else {
            return false;
        };
        let step_num = match cell {
            ParsedCell::Number(n)
                if n.dim == Dimension::Count && n.unit.is_empty() && !n.signed && n.value.fract() == 0.0 =>
            {
                n.value as i64
            }
            ParsedCell::Text { text, .. } => match text.strip_prefix('#') {
                Some(digits) => match digits.parse::<i64>() {
                    Ok(parsed) => parsed,
                    Err(_) => return false,
                },
                None => return false,
            },
            _ => return false,
        };
        match expected {
            None if step_num == 0 || step_num == 1 => expected = Some(step_num + 1),
            Some(exp) if step_num == exp => expected = Some(exp + 1),
            _ => return false,
        }
    }
    header_is_index || scan.has_later_text
}

fn is_sequence_column(header: &str, scan: &ColScan<'_>) -> bool {
    if scan.active_rows.len() < 2 {
        return false;
    }
    let header_is_seq = in_pipe_list(SEQ_HEADER_LIST, &header.trim().to_ascii_lowercase());
    let (mut seq_like, mut non_missing) = (0usize, 0usize);
    for &row_idx in scan.active_rows {
        let Some(cell) = scan.cells.get(row_idx).and_then(|row| row.get(scan.index)) else {
            continue;
        };
        match cell {
            ParsedCell::Missing { .. } => {}
            ParsedCell::Number(n) => {
                non_missing += 1;
                let is_year = (1900.0..=2100.0).contains(&n.value) && n.value.fract() == 0.0;
                if (header_is_seq || is_year) && n.dim == Dimension::Count && n.unit.is_empty() {
                    seq_like += 1;
                }
            }
            ParsedCell::Text { text, .. } => {
                non_missing += 1;
                if looks_like_sequence_token(text) || (header_is_seq && !scan.has_later_text) {
                    seq_like += 1;
                }
            }
        }
    }
    non_missing >= 2 && seq_like == non_missing
}

fn looks_like_sequence_token(text: &str) -> bool {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if in_pipe_list(SEQ_TOKEN_LIST, &lower) {
        return true;
    }
    if let Some(m) = trimmed.strip_suffix('월')
        && matches!(m.trim().parse::<u8>(), Ok(1..=12))
    {
        return true;
    }
    if let Some(ver) = lower.strip_prefix('v')
        && ver.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        && ver.chars().all(|ch| ch.is_ascii_digit() || ch == '.' || ch == '-')
    {
        return true;
    }
    if trimmed.len() >= 7
        && trimmed
            .get(..4)
            .is_some_and(|yr| yr.bytes().all(|b| b.is_ascii_digit()))
        && matches!(trimmed.as_bytes().get(4), Some(b'-' | b'/'))
        && trimmed
            .get(5..7)
            .is_some_and(|mo| mo.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    [
        "day ", "step ", "round ", "week ", "phase ", "epoch ", "q1 ", "q2 ", "q3 ", "q4 ",
    ]
    .iter()
    .any(|prefix| {
        lower
            .strip_prefix(prefix)
            .is_some_and(|r| r.trim().bytes().all(|b| b.is_ascii_digit()))
    })
}

#[cfg(test)]
mod happy {
    use super::*;

    fn assert_num(raw: &str, value: f64, dim: Dimension, unit: &str, figure: &str) {
        let cell = parse_cell(raw);
        assert!(
            matches!(cell, ParsedCell::Number(ref n) if n.value == value && n.dim == dim && n.unit == unit && n.figure == figure),
            "unexpected cell for {raw:?}: {cell:?}"
        );
    }

    #[test]
    fn parses_gfm_alignments_escaped_pipes_inline_code_and_outer_pipe_variants() {
        let with_pipes = [
            "| Expression | Left | Center | Right |",
            "| :--- | --- | :---: | ---: |",
            "| `a | b` | a \\| b | *note* | **355,108** |",
        ];
        let parsed = parse_table(&with_pipes);
        assert!(parsed.is_some());
        let Some(table) = parsed else { return };
        assert_eq!(
            table.alignments,
            vec![
                ColumnAlign::Left,
                ColumnAlign::Left,
                ColumnAlign::Center,
                ColumnAlign::Right
            ]
        );
        assert_eq!(
            (table.rows[0][0].text.as_str(), table.rows[0][0].emphasis),
            ("a | b", false)
        );
        assert_eq!(table.rows[0][1].text, "a | b");
        assert_eq!(
            (table.rows[0][2].text.as_str(), table.rows[0][2].emphasis),
            ("note", false)
        );
        assert_eq!(
            (table.rows[0][3].text.as_str(), table.rows[0][3].emphasis),
            ("355,108", true)
        );

        let bare = parse_table(&[
            "Metric | Before | After",
            "--- | ---: | ---:",
            "Tokens | 103,369 | __355,108__",
        ]);
        assert!(bare.is_some());
        let Some(bare_table) = bare else { return };
        assert_eq!(bare_table.column_count(), 3);
        assert_eq!(
            (bare_table.rows[0][2].text.as_str(), bare_table.rows[0][2].emphasis),
            ("355,108", true)
        );
    }

    #[test]
    fn normalizes_counts_percents_durations_bytes_currencies_rates_and_scores() {
        assert_eq!(
            parse_cell("**355,108**"),
            ParsedCell::Number(NumberCell {
                value: 355_108.0,
                dim: Dimension::Count,
                unit: String::new(),
                signed: false,
                approx: false,
                emphasis: true,
                figure: "355,108".to_string(),
                text: "355,108".to_string(),
                score_ratio: None,
            })
        );
        assert_num("103,369", 103_369.0, Dimension::Count, "", "103,369");
        assert_num("103 369", 103_369.0, Dimension::Count, "", "103 369");
        assert_num("54%", 54.0, Dimension::Percent, "%", "54%");
        assert_num("12.5 ms", 0.0125, Dimension::Duration, "s", "12.5 ms");
        assert!(
            matches!(parse_cell("+12%"), ParsedCell::Number(ref n) if n.value == 12.0 && n.dim == Dimension::Percent && n.signed)
        );
        assert!(
            matches!(parse_cell("-3"), ParsedCell::Number(ref n) if n.value == -3.0 && n.signed && n.dim == Dimension::Count)
        );
        assert!(
            matches!(parse_cell("−3"), ParsedCell::Number(ref n) if n.value == -3.0 && n.signed && n.dim == Dimension::Count)
        );
        assert!(
            matches!(parse_cell("~12.5 ms"), ParsedCell::Number(ref n) if n.value == 0.0125 && n.dim == Dimension::Duration && n.approx && n.figure == "~12.5 ms")
        );
        assert_num("500 µs", 0.0005, Dimension::Duration, "s", "500 µs");
        assert_num("1.5 min", 90.0, Dimension::Duration, "s", "1.5 min");
        assert_num("24 GiB", 25_769_803_776.0, Dimension::Bytes, "B", "24 GiB");
        assert_num("$12.50", 12.5, Dimension::Currency, "$", "$12.50");
        assert_num("₩10,000", 10_000.0, Dimension::Currency, "₩", "₩10,000");
        assert_num("2.5×", 2.5, Dimension::Rate, "x", "2.5×");
        assert_num("142.5 tok/s", 142.5, Dimension::Rate, "tok/s", "142.5 tok/s");
        assert!(
            matches!(parse_cell("12/12"), ParsedCell::Number(ref n) if n.value == 100.0 && n.dim == Dimension::Score && n.score_ratio == Some(1.0) && n.figure == "12/12")
        );
        assert!(
            matches!(parse_cell("95/100"), ParsedCell::Number(ref n) if n.value == 95.0 && n.dim == Dimension::Score && n.score_ratio == Some(0.95))
        );
        assert_eq!(
            parse_cell("—"),
            ParsedCell::Missing {
                text: "—".to_string()
            }
        );
    }

    #[test]
    fn separates_summary_rows_and_flags_mixed_dimension_columns_and_roles() {
        let mixed_lines = [
            "| 지표 | 반영 전 | 반영 후 |",
            "| --- | ---: | ---: |",
            "| 총 토큰 | 103,369 | **355,108** |",
            "| 적중률 | 54% | **78%** |",
            "| 지연 시간 | 42.0 ms | **12.5 ms** |",
            "| 합계 | 103,465 | 355,198 |",
        ];
        let mixed_parsed = parse_table(&mixed_lines);
        assert!(mixed_parsed.is_some());
        let Some(mixed_table) = mixed_parsed else { return };
        let mixed = analyze_table(&mixed_table);
        assert_eq!(
            (mixed.rows.as_slice(), mixed.totals.as_slice()),
            (&[0, 1, 2][..], &[3][..])
        );
        assert_eq!(mixed.columns[0].role, ColumnRole::Label);
        assert!(
            mixed.columns[1].role == ColumnRole::Measure && mixed.columns[1].mixed && mixed.columns[1].dim.is_none()
        );
        assert!(mixed.columns[2].role == ColumnRole::Measure && mixed.columns[2].mixed);
        assert!(mixed.any_mixed_column);

        let ranked_lines = [
            "| # | Month | Requests | Latency |",
            "| ---: | --- | ---: | ---: |",
            "| 1 | 2026-01 | 12,000 | 25 ms |",
            "| 2 | 2026-02 | 18,500 | 19 ms |",
            "| Total | — | 30,500 | 44 ms |",
        ];
        let ranked_parsed = parse_table(&ranked_lines);
        assert!(ranked_parsed.is_some());
        let Some(ranked_table) = ranked_parsed else { return };
        let ranked = analyze_table(&ranked_table);
        assert_eq!(
            (ranked.rows.as_slice(), ranked.totals.as_slice()),
            (&[0, 1][..], &[2][..])
        );
        assert_eq!(ranked.columns[0].role, ColumnRole::Index);
        assert_eq!(ranked.columns[1].role, ColumnRole::Sequence);
        assert_eq!(
            (ranked.columns[2].role, ranked.columns[2].dim, ranked.columns[2].mixed),
            (ColumnRole::Measure, Some(Dimension::Count), false)
        );
        assert_eq!(
            (ranked.columns[3].role, ranked.columns[3].dim, ranked.columns[3].mixed),
            (ColumnRole::Measure, Some(Dimension::Duration), false)
        );
        assert_eq!(
            (ranked.label_column, ranked.measure_columns.as_slice()),
            (Some(1), &[2, 3][..])
        );
    }
}

#[cfg(test)]
mod reject {
    use super::*;

    #[test]
    fn rejects_empty_missing_delimiter_single_column_and_ragged_tables() {
        assert_eq!(parse_table(&[]), None);
        assert_eq!(parse_table(&["| Metric | Value |"]), None);
        assert_eq!(
            parse_table(&[
                "| Metric | Before | After |",
                "| Tokens | 100 | 200 |",
                "| Cache | 50% | 80% |"
            ]),
            None
        );
        assert_eq!(parse_table(&["| Metric |", "| --- |", "| Tokens |"]), None);
        assert_eq!(
            parse_table(&[
                "| Metric | Before | After |",
                "| --- | ---: | ---: |",
                "| Tokens | 100 |"
            ]),
            None
        );
        assert_eq!(
            parse_table(&[
                "| c1 | c2 | c3 | c4 | c5 | c6 | c7 | c8 | c9 | c10 | c11 | c12 | c13 |",
                "| - | - | - | - | - | - | - | - | - | - | - | - | - |",
                "| 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 |",
            ]),
            None
        );
    }

    #[test]
    fn rejects_oversized_and_control_character_tables_and_keeps_dates_as_text() {
        assert_eq!(
            parse_table(&["| Metric | Value |", "| --- | ---: |", "| \x1b[31mError\x1b[0m | 42 |"]),
            None
        );
        assert_eq!(
            parse_table(&["| Metric | Value |", "| --- | ---: |", "| Hidden\0 | 42 |"]),
            None
        );
        assert_eq!(
            parse_table(&["| Metric | Value |", "| --- | ---: |", "| Split\rRow | 42 |"]),
            None
        );
        let wide_cell = format!("| {} | 42 |", "a".repeat(MAX_TABLE_BYTES));
        assert_eq!(
            parse_table(&["| Metric | Value |", "| --- | ---: |", wide_cell.as_str()]),
            None
        );
        let mut too_many_rows = vec!["| Metric | Value |", "| --- | ---: |"];
        too_many_rows.extend(std::iter::repeat_n("| Row | 1 |", MAX_TABLE_ROWS + 1));
        assert_eq!(parse_table(&too_many_rows), None);
        assert_eq!(
            parse_cell("2026-12-03"),
            ParsedCell::Text {
                text: "2026-12-03".to_string(),
                emphasis: false
            }
        );
        assert_eq!(
            parse_cell("N/A"),
            ParsedCell::Missing {
                text: "N/A".to_string()
            }
        );
    }
}
