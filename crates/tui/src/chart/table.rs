//! GFM Markdown table parser, numeric cell normalizer, and column-role analyzer.
//!
//! Parses bounded GFM tables without panicking on malformed or adversarial input,
//! normalizes numeric cells into [`Dimension`]-tagged values while preserving
//! written figures, and separates summary rows and column roles for planning.

use crate::chart::keywords::{
    COUNT_WORDS, INDEX_HEADERS, MISSING_VALUES, NAME_EN_WORDS, NAME_KO_ENDINGS, RATE_UNITS, SEQ_HEADERS, SEQ_TOKENS,
    SUMMARY_VALUES,
};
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

fn in_ascii_ci_list(list: &[&str], needle: &str) -> bool {
    !needle.is_empty() && list.iter().any(|item| item.eq_ignore_ascii_case(needle))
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
    if after_open.chars().next()?.is_whitespace() {
        return None;
    }
    let mut search_from = 0usize;
    while search_from <= after_open.len() {
        let pos = search_from + after_open.get(search_from..)?.find(marker)?;
        if pos > 0 {
            let inner = after_open.get(..pos)?;
            let after_close = after_open.get(pos + marker.len()..).and_then(|rem| rem.chars().next());
            let flank_ok = !inner.chars().last().is_some_and(char::is_whitespace);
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
    let bracket_end = after_open.find(']')?;
    let label = after_open.get(..bracket_end)?;
    if label.is_empty() || label.contains('[') {
        return None;
    }
    let after_url_open = after_open.get(bracket_end + 1..)?.strip_prefix('(')?;
    let mut depth = 0usize;
    let paren_end = after_url_open.char_indices().find_map(|(i, c)| match c {
        '(' => {
            depth += 1;
            None
        }
        ')' if depth == 0 => Some(i),
        ')' => {
            depth -= 1;
            None
        }
        _ => None,
    })?;
    Some((label, 1 + bracket_end + 2 + paren_end + 1))
}

/// Parse one raw Markdown cell into a [`ParsedCell`].
pub fn parse_cell(raw: &str) -> ParsedCell {
    let (cleaned, emphasis) = strip_inline_marks(raw);
    let text = cleaned.trim().to_string();
    if text.is_empty() || in_ascii_ci_list(MISSING_VALUES, &text) {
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
    if let Some((scaled, rest)) = take_myriads(magnitude, after_number) {
        return match (leading_currency, rest) {
            (Some(currency), "") => Some((Dimension::Currency, currency.to_string(), scaled)),
            (Some(_), _) => None,
            (None, _) => classify_suffix(None, scaled, rest),
        };
    }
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
    in_ascii_ci_list(COUNT_WORDS, unit_str).then(|| (Dimension::Count, unit_str.to_string(), scaled_mag))
}

/// A figure written in units of ten thousand, such as `1억 2천만` or `940만 명`,
/// and what follows it. `after_number` starts right after the first number.
fn take_myriads(magnitude: f64, after_number: &str) -> Option<(f64, &str)> {
    const SMALL: [(char, f64); 3] = [('백', 1e2), ('천', 1e3), ('千', 1e3)];
    const LARGE: [(char, f64); 7] = [
        ('만', 1e4),
        ('万', 1e4),
        ('억', 1e8),
        ('億', 1e8),
        ('亿', 1e8),
        ('조', 1e12),
        ('兆', 1e12),
    ];
    let unit = |text: &str, units: &[(char, f64)]| {
        let first = text.chars().next()?;
        units.iter().find(|(name, _)| *name == first).map(|(_, scale)| *scale)
    };
    let (mut total, mut group, mut rest) = (0.0, magnitude, after_number);
    let mut below = f64::INFINITY;
    loop {
        let small = unit(rest, &SMALL);
        rest = small.map_or(rest, |_| rest.trim_start_matches(['백', '천', '千']));
        let large = unit(rest, &LARGE);
        let scale = small.unwrap_or(1.0) * large.unwrap_or(1.0);
        // `1만 2억` is no figure, and neither is a number without a unit first.
        if (small.is_none() && large.is_none() && total == 0.0) || large.unwrap_or(1.0) >= below {
            return None;
        }
        total += group * scale;
        let Some(large) = large else { break };
        below = large;
        rest = rest.strip_prefix(|_: char| true)?;
        match take_number_prefix(rest.trim_start()) {
            Some((next, after)) => (group, rest) = (next, after),
            None => break,
        }
    }
    Some((total, rest.trim()))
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
    if in_ascii_ci_list(RATE_UNITS, unit) {
        return Some(unit.to_string());
    }
    if unit.eq_ignore_ascii_case("/s") || unit.eq_ignore_ascii_case("/sec") {
        return Some("/s".to_string());
    }
    if unit.eq_ignore_ascii_case("/m") || unit.eq_ignore_ascii_case("/min") {
        return Some("/min".to_string());
    }
    if unit.eq_ignore_ascii_case("/h") || unit.eq_ignore_ascii_case("/hr") {
        return Some("/h".to_string());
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
        if in_ascii_ci_list(SUMMARY_VALUES, cleaned) {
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
    } else if names_things(&name, scan) {
        // `Port | Requests` has nothing else to label its bars with.
        if scan.is_key_slot && !scan.has_later_text {
            ColumnRole::Label
        } else {
            ColumnRole::Index
        }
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
    let header_is_index = in_ascii_ci_list(INDEX_HEADERS, header.trim());
    // Three rows counting 1, 2, 3 before their names are a list, whatever the
    // column is called.
    let counts_rows = header.trim().is_empty() || scan.active_rows.len() >= 3;
    if !header_is_index && !(scan.index == 0 && counts_rows && scan.has_later_text) {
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

/// Whether the numbers of a column are names, such as ports, issues or phone
/// numbers. A bar for one says nothing, so they are neither drawn nor compared.
fn names_things(header: &str, scan: &ColScan<'_>) -> bool {
    let (mut numbers, mut years, mut zero_led) = (0usize, 0usize, false);
    for &row_idx in scan.active_rows {
        match scan.cells.get(row_idx).and_then(|row| row.get(scan.index)) {
            Some(ParsedCell::Number(n)) => {
                let digits = n.text.trim();
                if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                    return false;
                }
                numbers += 1;
                years += usize::from((1900.0..=2100.0).contains(&n.value));
                zero_led |= digits.len() > 1 && digits.starts_with('0');
            }
            Some(ParsedCell::Text { .. }) => return false,
            Some(ParsedCell::Missing { .. }) | None => {}
        }
    }
    if numbers == 0 {
        return false;
    }
    let header = header.trim();
    let word = header
        .rsplit(|ch: char| !ch.is_alphanumeric())
        .find(|word| !word.is_empty())
        .unwrap_or(header);
    zero_led
        || years == numbers
        || in_ascii_ci_list(NAME_EN_WORDS, word)
        || word.ends_with("Id")
        || NAME_KO_ENDINGS.iter().any(|ending| word.ends_with(ending))
}

fn is_sequence_column(header: &str, scan: &ColScan<'_>) -> bool {
    if scan.active_rows.len() < 2 {
        return false;
    }
    let header_is_seq = in_ascii_ci_list(SEQ_HEADERS, header.trim());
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
    if in_ascii_ci_list(SEQ_TOKENS, trimmed) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(m) = trimmed.strip_suffix('월')
        && matches!(m.trim().parse::<u8>(), Ok(1..=12))
    {
        return true;
    }
    // `2026년 12월`, `12월 1일`, `3분기`, `2주차`.
    if trimmed.starts_with(|ch: char| ch.is_ascii_digit())
        && ["년", "월", "일", "분기", "주차", "회차"]
            .iter()
            .any(|unit| trimmed.ends_with(unit))
        && trimmed
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch == ' ' || "년월일분기주회차".contains(ch))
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
