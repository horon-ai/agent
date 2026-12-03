//! The frontmatter of one rule file, read without loading its body.
//!
//! Discovery needs only the metadata: its optional explicit name, whether the
//! rule always applies, its description, its globs, the agents it is for, and
//! whether it is enabled. The file is read 4 KiB at a time until the closing
//! delimiter, up to 16 KiB; a frontmatter larger than that, or one never
//! closed, falls back to one full read so the result matches what parsing the
//! whole file would give.
//!
//! The parser is lenient on purpose. Rule files are written for several tools,
//! and a value that does not parse as YAML is read again line by line as
//! `key: value`, the way `omp` treats it, instead of dropping the rule.

use std::io::Read;
use std::path::Path;

const CHUNK: usize = 4 * 1024;
const PREFIX_MAX: usize = 16 * 1024;

/// What a rule file says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RuleMeta {
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) globs: Vec<String>,
    pub(super) always_apply: bool,
    pub(super) enabled: bool,
    pub(super) agents: Vec<String>,
}

impl Default for RuleMeta {
    fn default() -> Self {
        Self {
            name: None,
            description: None,
            globs: Vec::new(),
            always_apply: false,
            enabled: true,
            agents: Vec::new(),
        }
    }
}

/// Read the metadata of the rule at `path`.
pub(super) fn read_meta(path: &Path) -> std::io::Result<RuleMeta> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(CHUNK);
    let mut chunk = [0u8; CHUNK];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
        match scan(&buf, false) {
            Scan::Absent => return Ok(RuleMeta::default()),
            Scan::Closed(yaml) => return Ok(parse_meta(&yaml)),
            Scan::Open => {}
        }
        if buf.len() >= PREFIX_MAX {
            file.read_to_end(&mut buf)?;
            break;
        }
    }
    Ok(match scan(&buf, true) {
        Scan::Closed(yaml) => parse_meta(&yaml),
        // Never closed: the whole file is body, as `split` treats it.
        Scan::Absent | Scan::Open => RuleMeta::default(),
    })
}

/// The body of a rule file: everything after the frontmatter, trimmed.
pub(super) fn body_of(text: &str) -> &str {
    split(text).1.trim()
}

/// The frontmatter text and the body. A file without a closed frontmatter is
/// all body.
pub(super) fn split(text: &str) -> (Option<&str>, &str) {
    split_inner(text, true)
}

fn split_inner(text: &str, eof: bool) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.trim_start().strip_prefix("---") else {
        return (None, text);
    };
    let Some(rest) = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n')) else {
        return (None, text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if (eof || line.ends_with('\n')) && line.trim_end_matches(['\r', '\n']) == "---" {
            return (Some(&rest[..offset]), &rest[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, text)
}

enum Scan {
    /// The file does not start with a frontmatter.
    Absent,
    /// The frontmatter is closed; this is its text.
    Closed(String),
    /// More bytes are needed to decide.
    Open,
}

fn scan(buf: &[u8], eof: bool) -> Scan {
    let text = match std::str::from_utf8(buf) {
        Ok(text) => text,
        // A chunk may end inside a character; decide on the complete prefix.
        Err(error) => std::str::from_utf8(&buf[..error.valid_up_to()]).unwrap_or(""),
    };
    let head = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
    if head.len() < 4 {
        return if eof { Scan::Absent } else { Scan::Open };
    }
    if !(head.starts_with("---\n") || head.starts_with("---\r\n")) {
        return Scan::Absent;
    }
    match split_inner(text, eof) {
        (Some(yaml), _) => Scan::Closed(yaml.to_string()),
        (None, _) => Scan::Open,
    }
}

fn parse_meta(yaml: &str) -> RuleMeta {
    let mut meta = RuleMeta::default();
    for (key, value) in fields(yaml) {
        match normalize(&key).as_str() {
            "name" => meta.name = Some(scalar(&value).as_deref().unwrap_or("").to_string()),
            "description" => meta.description = scalar(&value).filter(|text| !text.is_empty()),
            "globs" | "applyto" => {
                for glob in list(&value) {
                    if !meta.globs.contains(&glob) {
                        meta.globs.push(glob);
                    }
                }
            }
            "alwaysapply" => meta.always_apply = truthy(&value),
            "trigger" => {
                if scalar(&value).is_some_and(|text| text.eq_ignore_ascii_case("always_on")) {
                    meta.always_apply = true;
                }
            }
            "enabled" => meta.enabled = !falsy(&value),
            "agents" => meta
                .agents
                .extend(list(&value).into_iter().map(|agent| agent.to_ascii_lowercase())),
            _ => {}
        }
    }
    meta
}

/// The key/value pairs of a frontmatter: the YAML mapping when it parses,
/// otherwise one pair per `key: value` line with each value parsed alone.
fn fields(yaml: &str) -> Vec<(String, serde_yaml::Value)> {
    if yaml.trim().is_empty() {
        return Vec::new();
    }
    if let Ok(mapping) = serde_yaml::from_str::<serde_yaml::Mapping>(yaml) {
        return mapping
            .into_iter()
            .filter_map(|(key, value)| key.as_str().map(|key| (key.to_string(), value)))
            .collect();
    }
    yaml.lines()
        .filter(|line| !line.starts_with([' ', '\t', '#', '-']))
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| !key.trim().is_empty())
        .map(|(key, value)| {
            let value = value.trim();
            let parsed = match serde_yaml::from_str(value) {
                Ok(serde_yaml::Value::Mapping(_)) if !value.starts_with('{') => {
                    serde_yaml::Value::String(value.to_string())
                }
                Ok(parsed) => parsed,
                Err(_) => serde_yaml::Value::String(value.to_string()),
            };
            (key.trim().to_string(), parsed)
        })
        .collect()
}

/// `alwaysApply`, `always_apply` and `always-apply` name the same key.
fn normalize(key: &str) -> String {
    key.chars()
        .filter(|ch| !matches!(ch, '-' | '_'))
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn scalar(value: &serde_yaml::Value) -> Option<String> {
    match value {
        serde_yaml::Value::String(text) => Some(text.trim().to_string()),
        serde_yaml::Value::Bool(flag) => Some(flag.to_string()),
        serde_yaml::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A sequence, or one string holding a comma-separated list.
fn list(value: &serde_yaml::Value) -> Vec<String> {
    let items: Vec<String> = match value {
        serde_yaml::Value::Sequence(items) => items.iter().filter_map(scalar).collect(),
        other => match scalar(other) {
            Some(text) => text
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(str::to_string)
                .collect(),
            None => return Vec::new(),
        },
    };
    items
        .into_iter()
        .map(|item| item.trim().trim_matches('"').trim_matches('\'').trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

fn truthy(value: &serde_yaml::Value) -> bool {
    match value {
        serde_yaml::Value::Bool(flag) => *flag,
        other => scalar(other).is_some_and(|text| text.eq_ignore_ascii_case("true")),
    }
}

fn falsy(value: &serde_yaml::Value) -> bool {
    match value {
        serde_yaml::Value::Bool(flag) => !*flag,
        other => scalar(other).is_some_and(|text| text.eq_ignore_ascii_case("false")),
    }
}
