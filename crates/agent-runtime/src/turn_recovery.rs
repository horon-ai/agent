//! Deterministic classification of an unexpected turn stop.
//!
//! Pure over the provider stop reason and the final assistant text.

/// How much automatic recovery the caller is willing to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecoveryMode {
    /// Never act on any class.
    Off,
    /// Act on provable truncation and unclosed structure only.
    #[default]
    Conservative,
    /// Act on every non-clean class, including the semantic guess.
    Aggressive,
}

/// Why a turn ended, as far as the harness can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryClass {
    /// The turn ended the way a finished turn ends.
    CleanStop,
    /// The provider reported a length or token budget stop.
    BudgetTruncated,
    /// The final text leaves a fence or a list item open.
    UnclosedStructure,
    /// The final sentence announces work with nothing after it.
    SemanticPrematureStop,
}

/// Maximum synthetic continuations a single run may spend.
pub const MAX_AUTO_CONTINUATIONS: u8 = 2;

impl RecoveryClass {
    /// True when the turn needs no recovery.
    pub fn is_clean(self) -> bool {
        matches!(self, Self::CleanStop)
    }
}

impl RecoveryMode {
    /// Whether this mode acts on `class`.
    pub fn acts_on(self, class: RecoveryClass) -> bool {
        match self {
            Self::Off => false,
            Self::Conservative => matches!(class, RecoveryClass::BudgetTruncated | RecoveryClass::UnclosedStructure),
            Self::Aggressive => !class.is_clean(),
        }
    }
}

/// Classify a stopped turn from its stop reason and final assistant text.
pub fn classify(stop_reason: &str, final_text: &str) -> RecoveryClass {
    if is_budget_stop(stop_reason) {
        return RecoveryClass::BudgetTruncated;
    }
    if has_unclosed_fence(final_text) || has_trailing_empty_list_marker(final_text) {
        return RecoveryClass::UnclosedStructure;
    }
    if has_premature_announcement(final_text) {
        return RecoveryClass::SemanticPrematureStop;
    }
    RecoveryClass::CleanStop
}

fn is_budget_stop(stop_reason: &str) -> bool {
    let reason = stop_reason.trim().to_ascii_lowercase();
    !reason.is_empty()
        && (reason.contains("length")
            || reason.contains("max_tokens")
            || reason.contains("max_output_tokens")
            || reason.contains("trunc")
            || reason.contains("budget"))
}

#[derive(Debug, Clone, Copy)]
struct FenceLine<'a> {
    delim: char,
    len: usize,
    info: &'a str,
}

fn leading_indent(line: &str) -> usize {
    let mut cols = 0;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4,
            _ => break,
        }
    }
    cols
}

fn fence_line(line: &str) -> Option<FenceLine<'_>> {
    if leading_indent(line) >= 4 {
        return None;
    }
    let rest = line.trim_start();
    let delim = rest.chars().next()?;
    if delim != '`' && delim != '~' {
        return None;
    }
    let len = rest.chars().take_while(|ch| *ch == delim).count();
    if len < 3 {
        return None;
    }
    let info = &rest[len..];
    if delim == '`' && info.contains('`') {
        return None;
    }
    Some(FenceLine { delim, len, info })
}

fn has_unclosed_fence(text: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in text.split('\n') {
        let Some(fence) = fence_line(line) else {
            continue;
        };
        match open {
            None => open = Some((fence.delim, fence.len)),
            Some((delim, len)) => {
                if fence.delim == delim && fence.len >= len && fence.info.trim().is_empty() {
                    open = None;
                }
            }
        }
    }
    open.is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerKind {
    Unordered(char),
    Ordered(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Marker {
    indent: usize,
    kind: MarkerKind,
}

fn parse_marker(line: &str) -> Option<(Marker, usize)> {
    let indent = leading_indent(line);
    if indent >= 4 {
        return None;
    }
    let body = line.trim();
    let bytes = body.as_bytes();
    let (kind, len) = match bytes.first()? {
        b'-' | b'*' | b'+' => (MarkerKind::Unordered(bytes[0] as char), 1),
        b'0'..=b'9' => {
            let digits = bytes.iter().take_while(|byte| byte.is_ascii_digit()).count();
            if digits > 9 {
                return None;
            }
            let delim = *bytes.get(digits)?;
            if delim != b'.' && delim != b')' {
                return None;
            }
            (MarkerKind::Ordered(delim as char), digits + 1)
        }
        _ => return None,
    };
    let after = body.get(len..)?;
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    Some((Marker { indent, kind }, len))
}

fn has_trailing_empty_list_marker(text: &str) -> bool {
    let mut nonblank = text.rsplit('\n').filter(|line| !line.trim().is_empty());
    let Some(last) = nonblank.next() else {
        return false;
    };
    let Some((marker, marker_len)) = parse_marker(last) else {
        return false;
    };
    if last.trim().len() != marker_len {
        return false;
    }
    let Some(previous) = nonblank.next() else {
        return false;
    };
    let Some((previous_marker, _)) = parse_marker(previous) else {
        return false;
    };
    previous_marker.indent == marker.indent && previous_marker.kind == marker.kind
}

const ANNOUNCEMENT_MARKERS: &[&str] = &[
    "i'll ",
    "i will ",
    "i'm going to ",
    "i am going to ",
    "let me now ",
    "next, i'll ",
    "next i'll ",
    "now i'll ",
];

fn has_premature_announcement(text: &str) -> bool {
    let Some(last) = text.split('\n').rev().find(|line| !line.trim().is_empty()) else {
        return false;
    };
    let lower = last.trim().to_ascii_lowercase();
    if !(lower.ends_with('.') || lower.ends_with(':') || lower.ends_with('…')) {
        return false;
    }
    let sentence = strip_list_marker(&lower);
    ANNOUNCEMENT_MARKERS
        .iter()
        .any(|marker| sentence_starts_with(sentence, marker))
}

fn strip_list_marker(line: &str) -> &str {
    match parse_marker(line) {
        Some((_, len)) => {
            let rest = &line[len..];
            if rest.is_empty() { line } else { rest.trim_start() }
        }
        None => line,
    }
}

fn sentence_starts_with(line: &str, marker: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = line[from..].find(marker) {
        let idx = from + pos;
        if idx == 0 || is_sentence_boundary(&line[..idx]) {
            return true;
        }
        from = idx + marker.len();
    }
    false
}

fn is_sentence_boundary(prefix: &str) -> bool {
    let trimmed = prefix.trim_end();
    trimmed.ends_with('.')
        || trimmed.ends_with('?')
        || trimmed.ends_with('!')
        || trimmed.ends_with(':')
        || trimmed.ends_with(';')
}
