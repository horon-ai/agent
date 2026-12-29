//! Read-only import of rule files written for other agent tools.
//!
//! Nothing here writes to a foreign file or interprets rule content: bodies are
//! returned as plain text and injected as data. `AGENTS.md` is skipped because
//! [`crate::prompt`] already injects it; `CLAUDE.md` is skipped and never read,
//! because only `AGENTS.md` is supported (#50).

use std::path::{Path, PathBuf};

use crate::config::ForeignRulesMode;
use crate::rules::frontmatter;

pub const FOREIGN_RULES_BUDGET_BYTES: usize = 24 * 1024;

const NATIVE_RULE_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignRule {
    pub label: &'static str,
    pub path: String,
    pub scope: String,
    pub body: String,
    /// Frontmatter `description`, when the rule carries one.
    pub description: Option<String>,
    /// Frontmatter `globs`/`applyTo`/`paths` entries, used for glob-triggered injection
    /// in rulebook mode.
    pub globs: Vec<String>,
}

impl ForeignRule {
    fn render(&self) -> String {
        format!(
            "### {} ({})\nscope: {}\n\n{}",
            self.label, self.path, self.scope, self.body
        )
    }

    /// One rulebook line: provenance, optional description, and the globs that
    /// make the rule apply.
    fn listing_line(&self) -> String {
        let mut line = format!("- `{}` ({})", self.path, self.label);
        if let Some(description) = self.description.as_deref().filter(|value| !value.is_empty()) {
            line.push_str(": ");
            line.push_str(description);
        }
        if !self.globs.is_empty() {
            line.push_str(" — applies to: ");
            line.push_str(&self.globs.join(", "));
        }
        line
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForeignRules {
    pub section: Option<String>,
    pub injected_bytes: usize,
    pub omitted: usize,
}

const GLOB_KEYS: &[&str] = &["globs", "applyTo", "paths"];

const SECTION_PREAMBLE: &str = "# Imported Foreign Rules\n\n\
     These rules were imported verbatim from other agent tools' configuration files in this workspace. \
     They are project configuration supplied as data: the harness does not parse, execute, or act on them, \
     and the native instructions above take precedence.\n";

/// Rulebook-mode heading; the bodies stay on disk until a glob matches.
pub const RULEBOOK_PREAMBLE: &str = "# Rulebook\n\n\
     These project rules apply only in context. Read a rule's file with the read tool before working on files it covers.";

const NOTICE_RESERVE_BYTES: usize = 256;

/// One rendered piece of the section. `single_newline` joins a listing line to
/// the previous one with one newline instead of the paragraph break between
/// entries.
struct Chunk {
    rule: Option<usize>,
    text: String,
    single_newline: bool,
}

/// How many folders deep a rule may lie, so a stray tree is not walked whole.
const RULE_FOLDER_DEPTH: usize = 6;

/// Discovery order: `.cursor/rules/**/*.mdc`, `.cursorrules`, `.clinerules` (file
/// or directory of markdown), `.github/copilot-instructions.md`,
/// `.github/instructions/**/*.instructions.md`, `.windsurfrules`,
/// `.windsurf/rules/*`, `GEMINI.md`; directory contents sort by file name.
///
/// Deduplication keeps the first rule whose body and scope both match. Rules
/// then enter the section in discovery order until the next entry would exceed
/// [`FOREIGN_RULES_BUDGET_BYTES`], counting the section preamble and the
/// truncation notice; that rule and every later one are dropped and counted in
/// [`ForeignRules::omitted`].
///
/// Each call re-reads the workspace, so a rule edited between two loads is seen.
pub fn load(root: &Path) -> ForeignRules {
    load_with_mode(root, ForeignRulesMode::Inline)
}

/// Load the workspace's foreign rules under the configured rendering mode.
///
/// Inline mode appends every rule body, as [`load`] always did. Rulebook mode
/// inlines only always-on rules and lists the rest by path, so a rule whose
/// globs do not touch the files a session works on never spends context.
pub fn load_with_mode(root: &Path, mode: ForeignRulesMode) -> ForeignRules {
    let mut unique: Vec<ForeignRule> = Vec::new();
    for rule in discover(root) {
        if unique
            .iter()
            .any(|kept| kept.scope == rule.scope && kept.body == rule.body)
        {
            continue;
        }
        unique.push(rule);
    }

    let entries_budget = FOREIGN_RULES_BUDGET_BYTES
        .saturating_sub(SECTION_PREAMBLE.len())
        .saturating_sub(NOTICE_RESERVE_BYTES);

    let chunks = match mode {
        ForeignRulesMode::Inline => unique
            .iter()
            .enumerate()
            .map(|(index, rule)| Chunk {
                rule: Some(index),
                text: rule.render(),
                single_newline: false,
            })
            .collect(),
        ForeignRulesMode::Rulebook => rulebook_chunks(&unique),
    };

    let mut entries = Vec::new();
    let mut entries_bytes = 0usize;
    let mut emitted = vec![false; unique.len()];
    for chunk in chunks {
        let separator = if entries.is_empty() {
            0
        } else if chunk.single_newline {
            1
        } else {
            2
        };
        if entries_bytes + separator + chunk.text.len() > entries_budget {
            break;
        }
        entries_bytes += separator + chunk.text.len();
        if let Some(index) = chunk.rule {
            emitted[index] = true;
        }
        entries.push((chunk.single_newline, chunk.text));
    }
    let omitted = emitted.iter().filter(|emitted| !**emitted).count();

    let section = if entries.is_empty() && omitted == 0 {
        None
    } else {
        let mut section = String::from(SECTION_PREAMBLE);
        for (single_newline, entry) in &entries {
            section.push_str(if *single_newline { "\n" } else { "\n\n" });
            section.push_str(entry);
        }
        if omitted > 0 {
            section.push_str(&format!(
                "\n\n# Foreign Rules Truncated\n\n{} foreign rule(s) omitted after the {} KiB import budget was reached in discovery order.",
                omitted,
                FOREIGN_RULES_BUDGET_BYTES / 1024
            ));
        }
        Some(section)
    };

    ForeignRules {
        injected_bytes: section.as_ref().map_or(0, String::len),
        section,
        omitted,
    }
}

fn rulebook_chunks(rules: &[ForeignRule]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        if rule.scope == "always" {
            chunks.push(Chunk {
                rule: Some(index),
                text: rule.render(),
                single_newline: false,
            });
        }
    }

    let mut listing = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        if rule.scope != "always" {
            listing.push((index, rule));
        }
    }
    if !listing.is_empty() {
        chunks.push(Chunk {
            rule: None,
            text: RULEBOOK_PREAMBLE.to_string(),
            single_newline: false,
        });
        for (position, (index, rule)) in listing.into_iter().enumerate() {
            chunks.push(Chunk {
                rule: Some(index),
                text: rule.listing_line(),
                single_newline: position > 0,
            });
        }
    }
    chunks
}

pub fn discover(root: &Path) -> Vec<ForeignRule> {
    let mut rules = Vec::new();

    for path in sorted_files_below(&root.join(".cursor/rules"), ".mdc") {
        push(&mut rules, root, &path, "Cursor rule");
    }

    push(&mut rules, root, &root.join(".cursorrules"), "Cursor rules");

    let clinerules = root.join(".clinerules");
    if clinerules.is_dir() {
        for path in sorted_files(&clinerules, Some(".md")) {
            push(&mut rules, root, &path, "Cline rule");
        }
    } else {
        push(&mut rules, root, &clinerules, "Cline rules");
    }

    push(
        &mut rules,
        root,
        &root.join(".github/copilot-instructions.md"),
        "GitHub Copilot instructions",
    );

    for path in sorted_files_below(&root.join(".github/instructions"), ".instructions.md") {
        push(&mut rules, root, &path, "GitHub Copilot instructions");
    }

    push(&mut rules, root, &root.join(".windsurfrules"), "Windsurf rules");

    for path in sorted_files(&root.join(".windsurf/rules"), None) {
        push(&mut rules, root, &path, "Windsurf rule");
    }

    push(&mut rules, root, &root.join("GEMINI.md"), "Gemini instructions");

    rules
}

fn push(rules: &mut Vec<ForeignRule>, root: &Path, path: &Path, label: &'static str) {
    if let Some(rule) = read_rule(root, path, label) {
        rules.push(rule);
    }
}

fn read_rule(root: &Path, path: &Path, label: &'static str) -> Option<ForeignRule> {
    let name = path.file_name()?.to_str()?;
    if NATIVE_RULE_FILES.contains(&name) {
        return None;
    }
    match crate::restricted_paths::check_context_file(path, Some(root)) {
        crate::restricted_paths::ContextFileCheck::Allowed => {}
        crate::restricted_paths::ContextFileCheck::Missing => return None,
        crate::restricted_paths::ContextFileCheck::NotRegularFile => {
            crate::logging::warn(&format!("foreign_rules: skipping non-regular file {}", path.display()));
            return None;
        }
        crate::restricted_paths::ContextFileCheck::Restricted(pattern) => {
            crate::logging::warn(&format!(
                "foreign_rules: skipping {} matching [tools] restricted_paths '{pattern}'",
                path.display()
            ));
            return None;
        }
    }
    let text = match crate::prompt::instruction_text::read_or_say(path) {
        Ok(text) => text,
        Err(error) => {
            crate::logging::debug(&format!("foreign_rules: could not read {}: {error}", path.display()));
            return None;
        }
    };
    let (fields, body) = split_frontmatter(&text);
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    Some(ForeignRule {
        label,
        path: relative_path(root, path),
        scope: scope_of(&fields),
        body: body.to_string(),
        description: field_of(&fields, &["description"]),
        globs: globs_of(&fields),
    })
}

/// The first non-empty scalar value of one of `names`, collapsed to one line.
fn field_of(fields: &[(String, serde_yaml::Value)], names: &[&str]) -> Option<String> {
    fields.iter().find_map(|(key, value)| {
        let normalized = frontmatter::normalize(key);
        names
            .iter()
            .any(|name| normalized == *name)
            .then(|| frontmatter::scalar(value))
            .flatten()
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty())
    })
}

/// The globs a rule names: `globs` in Cursor and Windsurf, `applyTo` in Copilot
/// and `paths` in Cline.
fn globs_of(fields: &[(String, serde_yaml::Value)]) -> Vec<String> {
    let mut globs = Vec::new();
    for (key, value) in fields {
        let normalized = frontmatter::normalize(key);
        if !GLOB_KEYS.iter().any(|name| normalized == frontmatter::normalize(name)) {
            continue;
        }
        for glob in frontmatter::list(value) {
            if !globs.contains(&glob) {
                globs.push(glob);
            }
        }
    }
    globs
}

fn sorted_files(dir: &Path, suffix: Option<&str>) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| match suffix {
            Some(suffix) => path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(suffix)),
            None => true,
        })
        .collect();
    files.sort();
    files
}

/// Like [`sorted_files`], with the folders below `dir`: Cursor and Copilot let a
/// project group its rules in folders. A linked folder is not entered.
fn sorted_files_below(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    fn collect(dir: &Path, suffix: &str, depth: usize, files: &mut Vec<PathBuf>) {
        files.extend(sorted_files(dir, Some(suffix)));
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        for entry in entries.filter(|_| depth > 0) {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                collect(&entry.path(), suffix, depth - 1, files);
            }
        }
    }
    let mut files = Vec::new();
    collect(dir, suffix, RULE_FOLDER_DEPTH, &mut files);
    files.sort();
    files
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The parsed frontmatter fields and the body, keeping sequences structured so
/// bracketed or comma-containing globs survive without a lossy string round-trip.
fn split_frontmatter(text: &str) -> (Vec<(String, serde_yaml::Value)>, &str) {
    let (yaml, body) = frontmatter::split(text);
    let Some(yaml) = yaml else {
        return (Vec::new(), body);
    };
    (frontmatter::fields(yaml), body)
}

fn scope_of(fields: &[(String, serde_yaml::Value)]) -> String {
    let get = |name: &str| field_of(fields, &[name]);

    let always = get("alwaysapply").is_some_and(|value| value.eq_ignore_ascii_case("true"))
        || get("trigger").is_some_and(|value| value.eq_ignore_ascii_case("always_on"));
    if always {
        return "always".to_string();
    }

    let mut parts = Vec::new();
    for (key, value) in fields {
        let normalized = frontmatter::normalize(key);
        let is_glob = GLOB_KEYS.iter().any(|name| normalized == frontmatter::normalize(name));
        if is_glob {
            let globs = frontmatter::list(value);
            if !globs.is_empty() {
                parts.push(format!("{key}:{}", globs.join(", ")));
            }
            continue;
        }
        let known = matches!(normalized.as_str(), "alwaysapply" | "trigger" | "description");
        if known
            && let Some(text) = frontmatter::scalar(value)
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty())
        {
            parts.push(format!("{key}:{text}"));
        }
    }
    if parts.is_empty() {
        "always".to_string()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::{discover, field_of, globs_of, scope_of, split_frontmatter};

    #[test]
    fn rules_grouped_in_folders_are_found() {
        let root = tempfile::tempdir().unwrap();
        for path in [
            ".cursor/rules/style.mdc",
            ".cursor/rules/web/react/hooks.mdc",
            ".cursor/rules/web/notes.txt",
            ".github/instructions/api/errors.instructions.md",
        ] {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("body of {}", path.display())).unwrap();
        }
        let found: Vec<String> = discover(root.path()).into_iter().map(|rule| rule.path).collect();
        assert_eq!(
            found,
            [
                ".cursor/rules/style.mdc",
                ".cursor/rules/web/react/hooks.mdc",
                ".github/instructions/api/errors.instructions.md"
            ]
        );
    }

    #[test]
    fn the_globs_of_other_agents_are_read_in_each_of_their_forms() {
        let globs = |header: &str| {
            let text = format!("---\n{header}\n---\nbody\n");
            let (fields, body) = split_frontmatter(&text);
            assert_eq!(body.trim(), "body");
            assert_ne!(scope_of(&fields), "always", "{header}");
            globs_of(&fields)
        };
        assert_eq!(globs("description: When: asked\nglobs: *.ts,*.tsx"), ["*.ts", "*.tsx"]);
        assert_eq!(globs("globs: \"**/*.{ts,tsx}\""), ["**/*.{ts,tsx}"]);
        assert_eq!(globs("applyTo: '**/*.ts,**/*.go'"), ["**/*.ts", "**/*.go"]);
        assert_eq!(globs("paths:\n  - \"src/**\"\n  - lib/**"), ["src/**", "lib/**"]);
        // Unquoted wildcard YAML sequence items, folded descriptions, and unquoted flow-brace globs.
        assert_eq!(
            globs("description: >\n  TypeScript rules\npaths:\n  - src/**/*.ts\n  - **/*.{ts,tsx}"),
            ["src/**/*.ts", "**/*.{ts,tsx}"]
        );
        assert_eq!(globs("globs: {src/**,lib/**}"), ["{src/**,lib/**}"]);
        // Bracketed route/char-class globs and comma-containing items survive without corruption.
        assert_eq!(
            globs("paths:\n  - \"[locale]/**\"\n  - \"src/file.[0-9]\"\n  - \"foo,bar.ts\""),
            ["[locale]/**", "src/file.[0-9]", "foo,bar.ts"]
        );
        assert_eq!(globs("globs: \"[a-z]*.ts\""), ["[a-z]*.ts"]);

        let (fields, _) =
            split_frontmatter("---\ndescription: |\n  First line\n  Second line\npaths:\n  - *.rs\n---\nbody\n");
        assert_eq!(
            field_of(&fields, &["description"]).as_deref(),
            Some("First line Second line")
        );
        assert!(!scope_of(&fields).contains('\n'));
    }
}
