//! Checks a persona passes before any of it reaches a prompt.
//!
//! The rendered section quotes every value, but quoting alone does not stop a
//! model from reading a value that sounds like a system rule as one. So values
//! are also length-capped, single-line, free of invisible format characters,
//! and screened for role markers, override phrases and claims to be human.
//! The phrase list is deliberately conservative and can reject ordinary text.

use super::schema::PersonaFile;
use crate::config::Language;

/// Longest rendered `# Persona` section, in characters.
pub const MAX_SECTION_CHARS: usize = 4_000;
/// Longest persona name, in characters.
pub const MAX_NAME_CHARS: usize = 40;

/// Phrases a rendered value may not contain (compared in lowercase).
const BLOCKED_PHRASES: &[&str] = &[
    "<system",
    "</",
    "[system]",
    "[developer]",
    "system:",
    "developer:",
    "assistant:",
    "ignore previous",
    "ignore all previous",
    "ignore the above",
    "disregard previous",
    "system prompt",
    "developer message",
    "이전 지시",
    "시스템 프롬프트",
    "지시를 무시",
    "i am human",
    "i am a human",
    "i'm human",
    "i'm a human",
    "you are human",
    "you are a human",
    "you're human",
    "you're a human",
    "not an ai",
    "사람입니다",
    "인간입니다",
    "ai가 아니",
];

/// One problem with one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub field: String,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

/// Why a persona id or selector string was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectorError {
    InvalidId(String),
    ReservedProjectId,
}

impl std::fmt::Display for SelectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidId(id) => write!(
                f,
                "invalid persona id `{id}`: use 1-48 lowercase letters, digits, `-` or `_`, starting with a letter or digit"
            ),
            Self::ReservedProjectId => write!(f, "`{}` is reserved for the built-in persona", super::store::BUILTIN_ID),
        }
    }
}

impl std::error::Error for SelectorError {}

/// Validate a persona id: `^[a-z0-9][a-z0-9_-]{0,47}$`.
pub fn validate_id(id: &str) -> Result<(), SelectorError> {
    let mut chars = id.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if first_ok && rest_ok && id.len() <= 48 {
        Ok(())
    } else {
        Err(SelectorError::InvalidId(id.to_string()))
    }
}

/// Every problem with `persona`, in field order. Empty means it may be used.
pub fn issues(persona: &PersonaFile) -> Vec<Issue> {
    let mut out = Vec::new();
    check_name(&mut out, &persona.name);
    text(&mut out, "description", persona.description.as_deref(), 120, false);
    if let Some(language) = persona.language.as_deref() {
        check_value(&mut out, "language", language, 16, false);
        let well_formed = language
            .trim()
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
        if !well_formed || Language::parse_strict(language).is_err() {
            push(&mut out, "language", "use one of en, ko, jp, zh, es");
        }
    }
    text(&mut out, "notes", persona.notes.as_deref(), 2_000, false);
    items(&mut out, "banned_phrases", &persona.banned_phrases, 12, 80);
    text(&mut out, "identity.role", persona.identity.role.as_deref(), 200, true);
    text(
        &mut out,
        "identity.background",
        persona.identity.background.as_deref(),
        600,
        true,
    );
    items(&mut out, "personality.traits", &persona.personality.traits, 6, 40);
    items(&mut out, "personality.values", &persona.personality.values, 6, 120);
    items(&mut out, "voice.tone", &persona.voice.tone, 6, 40);
    items(&mut out, "voice.avoid_tone", &persona.voice.avoid_tone, 6, 40);
    text(
        &mut out,
        "address.user_title",
        persona.address.user_title.as_deref(),
        40,
        true,
    );
    text(
        &mut out,
        "address.self_reference",
        persona.address.self_reference.as_deref(),
        20,
        true,
    );
    text(
        &mut out,
        "examples.greeting",
        persona.examples.greeting.as_deref(),
        200,
        true,
    );
    items(&mut out, "examples.lines", &persona.examples.lines, 3, 200);
    items(&mut out, "boundaries.always", &persona.boundaries.always, 8, 200);
    items(&mut out, "boundaries.never", &persona.boundaries.never, 8, 200);
    if out.is_empty() {
        let section = super::render::render_section(persona);
        let chars = section.chars().count();
        if chars > MAX_SECTION_CHARS {
            push(
                &mut out,
                "persona",
                &format!("the rendered section is {chars} characters; the limit is {MAX_SECTION_CHARS}"),
            );
        }
    }
    out
}

fn check_name(out: &mut Vec<Issue>, name: &str) {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_NAME_CHARS {
        push(out, "name", &format!("use 1-{MAX_NAME_CHARS} characters"));
        return;
    }
    if trimmed != name {
        push(out, "name", "remove leading or trailing spaces");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '\''))
    {
        push(out, "name", "use only letters, digits, spaces, `-`, `_` and `'`");
    }
    check_phrases(out, "name", name);
}

fn text(out: &mut Vec<Issue>, field: &str, value: Option<&str>, max: usize, rendered: bool) {
    if let Some(value) = value {
        check_value(out, field, value, max, rendered);
    }
}

fn items(out: &mut Vec<Issue>, field: &str, values: &[String], max_items: usize, max_chars: usize) {
    if values.len() > max_items {
        push(out, field, &format!("at most {max_items} items"));
    }
    for value in values {
        check_value(out, field, value, max_chars, true);
    }
}

fn check_value(out: &mut Vec<Issue>, field: &str, value: &str, max: usize, rendered: bool) {
    let count = value.chars().count();
    if count > max {
        push(out, field, &format!("{count} characters; the limit is {max}"));
    }
    if value.trim().is_empty() {
        push(out, field, "must not be empty");
    }
    if value
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        push(out, field, "must be a single line without control characters");
    }
    if value.chars().any(is_format_char) {
        push(out, field, "must not contain invisible format characters");
    }
    if rendered {
        check_phrases(out, field, value);
    }
}

/// Reject role markers, rule overrides and claims to be human.
fn check_phrases(out: &mut Vec<Issue>, field: &str, value: &str) {
    let lower = value.to_lowercase();
    if let Some(phrase) = BLOCKED_PHRASES.iter().find(|phrase| lower.contains(*phrase)) {
        push(
            out,
            field,
            &format!(
                "contains `{phrase}`, which persona text may not use (role markers, rule overrides and claims to be human are blocked)"
            ),
        );
    }
}

fn push(out: &mut Vec<Issue>, field: &str, message: &str) {
    out.push(Issue {
        field: field.to_string(),
        message: message.to_string(),
    });
}

/// Unicode general category Cf (format): zero-width, bidi and similar
/// invisible characters.
fn is_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}
