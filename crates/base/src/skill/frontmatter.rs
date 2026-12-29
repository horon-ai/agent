//! Frontmatter-only parsing for skill discovery.
//!
//! A catalog entry needs the name, description, and allowed tools, all of
//! which live in the YAML frontmatter. Reading 4 KiB at a time up to a 16 KiB
//! cap finds the closing delimiter without touching a multi-megabyte body; a
//! file whose frontmatter is larger than the cap (or that never closes it) falls
//! back to one full read so the result is exactly what the whole-file parser
//! would have produced.
//!
//! A body that is not valid UTF-8 is not rejected here: discovery never decodes
//! past the closing delimiter, so such a skill still lists, and [`super::Skill::body`]
//! reports the encoding error when the body is actually needed.

use anyhow::Result;
use serde::Deserialize;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Size of one incremental read while hunting for the closing delimiter.
pub(crate) const FRONTMATTER_CHUNK: usize = 4 * 1024;

/// Upper bound on the frontmatter hunt before falling back to a full read.
pub(crate) const FRONTMATTER_MAX: usize = 16 * 1024;

#[derive(Debug, Deserialize)]
pub(crate) struct SkillFrontmatter {
    pub(crate) name: String,
    pub(crate) description: String,
    #[serde(rename = "allowed-tools")]
    pub(crate) allowed_tools: Option<AllowedTools>,
    #[serde(
        rename = "disable-model-invocation",
        alias = "disable_model_invocation",
        alias = "disableModelInvocation",
        default
    )]
    disable_model_invocation: serde_yaml::Value,
}

impl SkillFrontmatter {
    /// Whether the author keeps the skill for the user to start.
    pub(crate) fn user_only(&self) -> bool {
        match &self.disable_model_invocation {
            serde_yaml::Value::Bool(set) => *set,
            serde_yaml::Value::String(text) => {
                let trimmed = text.trim();
                ["true", "yes", "on"]
                    .iter()
                    .any(|yes| trimmed.eq_ignore_ascii_case(yes))
            }
            _ => false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum AllowedTools {
    CommaDelimited(String),
    Sequence(Vec<String>),
}

impl AllowedTools {
    pub(crate) fn into_tools(self) -> Vec<String> {
        match self {
            Self::CommaDelimited(tools) => tools.split(',').map(|tool| tool.trim().to_string()).collect(),
            Self::Sequence(tools) => tools,
        }
    }
}

/// What one frontmatter read actually cost.
///
/// Discovery accumulates this per directory so a test can assert on its own
/// measurement: the process-wide counters are shared with every other test
/// running in parallel, which would make a delta assertion flaky.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadStats {
    pub(crate) files: u64,
    pub(crate) bytes: u64,
    /// Directories enumerated for this measurement. Discovery counts a scan
    /// here so a caller can prove a request enumerated a folder exactly once.
    pub(crate) dirs: u64,
}

impl ReadStats {
    fn one_file(bytes: usize) -> Self {
        Self {
            files: 1,
            bytes: bytes as u64,
            dirs: 0,
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.dirs += other.dirs;
    }
}

/// One full parse of a SKILL.md: its frontmatter and its trimmed body.
pub(crate) struct ParsedFrontmatter {
    pub(crate) frontmatter: SkillFrontmatter,
    pub(crate) body: String,
}

/// The closing delimiter with the line break before it: three dashes inside a
/// description do not end the frontmatter.
const CLOSING: &str = "\n---";

/// Parse YAML frontmatter from markdown.
pub(crate) fn parse_text(content: &str) -> Result<ParsedFrontmatter> {
    let content = content.trim_start_matches(BYTE_ORDER_MARK).trim();

    if !content.starts_with("---") {
        anyhow::bail!("Missing YAML frontmatter");
    }

    let rest = &content[3..];
    let end = rest
        .find(CLOSING)
        .ok_or_else(|| anyhow::anyhow!("Unclosed frontmatter"))?;

    let yaml = &rest[..end];
    let body = rest[end + CLOSING.len()..].trim().to_string();

    let frontmatter: SkillFrontmatter = crate::markdown_header::read(yaml)?;

    Ok(ParsedFrontmatter { frontmatter, body })
}

/// Read only the frontmatter of `path`, reporting what was read.
///
/// The process-wide counter is still bumped for every read: the structural gate
/// reads it from a single-threaded measurement. The returned [`ReadStats`] is
/// the caller's own measurement, which stays correct under parallel tests.
pub(crate) fn read_frontmatter(path: &Path) -> Result<(SkillFrontmatter, ReadStats)> {
    let (parsed, stats) = read_frontmatter_measured(path);
    horon_agent_perf_counters::record_skill_file_read(stats.bytes);
    Ok((parsed?, stats))
}

/// The same read, reporting its cost even when the parse fails.
///
/// A file whose YAML does not validate still had its bytes read, so the caller
/// gets the measurement alongside the error. Tests use this to assert their own
/// cost without depending on the process-wide counter.
pub(crate) fn read_frontmatter_measured(path: &Path) -> (Result<SkillFrontmatter>, ReadStats) {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => return (Err(error.into()), ReadStats::default()),
    };
    // Most frontmatter fits the first chunk, so it is parsed straight from the
    // stack buffer; the heap buffer is only grown when a second chunk is needed.
    let mut buf = Vec::new();
    let mut chunk = [0u8; FRONTMATTER_CHUNK];
    loop {
        let read = match file.read(&mut chunk) {
            Ok(read) => read,
            Err(error) => return (Err(error.into()), ReadStats::default()),
        };
        if read == 0 {
            break;
        }
        let scanned = if buf.is_empty() {
            scan(&chunk[..read])
        } else {
            buf.extend_from_slice(&chunk[..read]);
            scan(&buf)
        };
        let seen = if buf.is_empty() { read } else { buf.len() };
        match scanned {
            Ok(Some(frontmatter)) => return (Ok(frontmatter), ReadStats::one_file(seen)),
            Ok(None) => {}
            Err(error) => return (Err(error), ReadStats::one_file(seen)),
        }
        if buf.is_empty() {
            buf.reserve(FRONTMATTER_MAX);
            buf.extend_from_slice(&chunk[..read]);
        }
        if buf.len() >= FRONTMATTER_MAX {
            break;
        }
    }

    if let Err(error) = file.read_to_end(&mut buf) {
        return (Err(error.into()), ReadStats::one_file(buf.len()));
    }
    let stats = ReadStats::one_file(buf.len());
    let parsed = String::from_utf8(buf)
        .map_err(|_| anyhow::anyhow!("stream did not contain valid UTF-8"))
        .and_then(|content| parse_text(&content).map(|parsed| parsed.frontmatter));
    (parsed, stats)
}

/// Try to parse the frontmatter from what has been read so far.
///
/// `Ok(None)` means the closing delimiter is not inside the buffer yet (or the
/// buffer ends mid-character); the caller reads another chunk. `Err` is a real
/// parse failure and is reported as-is, exactly like a full-file parse.
fn scan(buf: &[u8]) -> Result<Option<SkillFrontmatter>> {
    let Some(prefix) = frontmatter_prefix(buf) else {
        return Ok(None);
    };
    let Ok(text) = std::str::from_utf8(prefix) else {
        return Ok(None);
    };
    parse_text(text).map(|parsed| Some(parsed.frontmatter))
}

/// Slice from the opening marker through the closing marker, or `None` while
/// the closing marker has not been read yet.
fn frontmatter_prefix(buf: &[u8]) -> Option<&[u8]> {
    let start = skip_leading_whitespace(buf)?;
    if !buf[start..].starts_with(b"---") {
        return None;
    }
    let rest = start + 3;
    let closing = buf[rest..]
        .windows(CLOSING.len())
        .position(|window| window == CLOSING.as_bytes())?;
    Some(&buf[start..rest + closing + CLOSING.len()])
}

/// What some editors on Windows put in front of a file.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// Byte offset of the first character that is neither whitespace nor a byte
/// order mark.
///
/// This matches the `str::trim()` that [`parse_text`] applies, so a file whose
/// frontmatter only starts after a non-ASCII space (a no-break space, say) is
/// still found in the first chunk instead of falling back to a full read.
/// `None` means the buffer holds only whitespace so far, or ends mid-character.
fn skip_leading_whitespace(buf: &[u8]) -> Option<usize> {
    let mut start = 0;
    while start < buf.len() {
        let rest = &buf[start..];
        let (ch, width) = if rest[0].is_ascii() {
            (rest[0] as char, 1)
        } else {
            let decoded = (2..=4.min(rest.len())).find_map(|width| match std::str::from_utf8(&rest[..width]) {
                Ok(text) => text.chars().next().map(|ch| (ch, width)),
                // The buffer ends inside this character. That is the expected
                // outcome at a chunk boundary, so the next width is tried.
                Err(_) => None,
            });
            decoded?
        };
        if !ch.is_whitespace() && ch != BYTE_ORDER_MARK {
            return Some(start);
        }
        start += width;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashes_in_a_description_and_a_byte_order_mark_leave_the_skill_whole() {
        for (mark, eol) in [("", "\n"), ("\u{feff}", "\r\n")] {
            let file = [
                "---",
                "name: split",
                "description: Cuts --- and keeps",
                "---",
                "Do it.",
                "---",
                "More.",
            ];
            let file = format!("{mark}{}", file.join(eol));
            let found = scan(file.as_bytes()).unwrap().expect("closed frontmatter");
            assert_eq!(found.description, "Cuts --- and keeps");
            let parsed = parse_text(&file).unwrap();
            assert_eq!(parsed.frontmatter.description, "Cuts --- and keeps");
            assert!(
                parsed.body.starts_with("Do it.") && parsed.body.ends_with("More."),
                "{}",
                parsed.body
            );
        }
    }

    #[test]
    fn a_skill_kept_for_the_user_says_so_in_any_spelling() {
        let user_only = |line: &str| {
            let text = format!("---\nname: a\ndescription: Deploy: staging & prod\n{line}\n---\nbody");
            super::parse_text(&text).unwrap().frontmatter.user_only()
        };
        assert!(user_only("disable-model-invocation: true"));
        assert!(user_only("disable-model-invocation: \" true \""));
        assert!(user_only("disable-model-invocation: \"yes\""));
        assert!(user_only("disable-model-invocation: on"));
        assert!(user_only("disable_model_invocation: true"));
        assert!(user_only("disableModelInvocation: true"));
        assert!(!user_only("disable-model-invocation: false"));
        assert!(!user_only("disable-model-invocation: [1, 2]"));
        assert!(!user_only("disable-model-invocation: 42"));
        assert!(!user_only("license: MIT"));
    }

    #[test]
    fn project_overlay_offered_hides_user_only_while_list_and_get_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let public_dir = root.join(".claude/skills/public-skill");
        let hidden_dir = root.join(".claude/skills/deploy-prod");
        std::fs::create_dir_all(&public_dir).unwrap();
        std::fs::create_dir_all(&hidden_dir).unwrap();
        std::fs::write(
            public_dir.join("SKILL.md"),
            "---\nname: public-skill\ndescription: General helper\n---\nHelp.\n",
        )
        .unwrap();
        std::fs::write(
            hidden_dir.join("SKILL.md"),
            "---\nname: deploy-prod\ndescription: Deploy: production release\ndisable-model-invocation: true\n---\nShip it.\n",
        )
        .unwrap();

        let registry = crate::skill::SkillRegistry::load_project_overlay(Some(root)).unwrap();
        assert!(registry.get("public-skill").is_some_and(|skill| !skill.user_only));
        assert!(registry.get("deploy-prod").is_some_and(|skill| skill.user_only));
        assert_eq!(registry.list().len(), 2);

        let offered: Vec<&str> = registry
            .offered()
            .into_iter()
            .map(|skill| skill.name.as_str())
            .collect();
        assert_eq!(offered, vec!["public-skill"]);

        let infos: Vec<crate::prompt::SkillInfo> = registry
            .offered()
            .into_iter()
            .map(|skill| crate::prompt::SkillInfo {
                name: skill.name.clone(),
                description: skill.description.clone(),
            })
            .collect();
        let section = crate::prompt::build_available_skills_section(&infos).unwrap();
        assert!(section.contains("public-skill"), "{section}");
        assert!(!section.contains("deploy-prod"), "{section}");
    }
}
