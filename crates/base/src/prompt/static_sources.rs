//! The files the static system prompt is assembled from.
//!
//! Every loader here goes to disk. A one-off prompt build calls them directly;
//! a long-lived agent reads them once per session boundary into
//! [`StaticPromptSources`] and its AGENTS.md snapshot, and hands those to the
//! builder on every request. Each probe of a candidate file is recorded with
//! [`horon_agent_perf_counters::record_prompt_source_read`], so the cost of an
//! unchanged request is a number the structural gate can read.

use std::borrow::Cow;
use std::path::Path;

use crate::restricted_paths::ContextFileCheck;

use super::{ContextInfo, DEFAULT_SYSTEM_PROMPT, instruction_text};

/// Instructions that add to the prompt.
fn read_context_file(path: &Path, working_dir: Option<&Path>) -> Option<String> {
    checked_read(path, working_dir, instruction_text::read_or_say)
}

/// `read` for a regular file that no `restricted_paths` pattern covers.
fn checked_read(path: &Path, working_dir: Option<&Path>, read: fn(&Path) -> std::io::Result<String>) -> Option<String> {
    match crate::restricted_paths::check_context_file(path, working_dir) {
        ContextFileCheck::Allowed => match read(path) {
            Ok(content) => Some(content),
            Err(error) => {
                crate::logging::warn(&format!("prompt: could not read {}: {error}", path.display()));
                None
            }
        },
        ContextFileCheck::Missing => None,
        ContextFileCheck::NotRegularFile => {
            crate::logging::warn(&format!("prompt: skipping non-regular file {}", path.display()));
            None
        }
        ContextFileCheck::Restricted(pattern) => {
            crate::logging::warn(&format!(
                "prompt: skipping {} matching [tools] restricted_paths '{pattern}'",
                path.display()
            ));
            None
        }
    }
}

/// Load the base system prompt, allowing the user to fully replace the built-in
/// [`DEFAULT_SYSTEM_PROMPT`]. Precedence: project `./.horon/system-prompt.md`,
/// then global `~/.horon/system-prompt.md`, then the built-in default.
///
/// This is a *replacement* hook. To merely add guidance on top of the default,
/// use `.horon/prompt-overlay.md` instead.
pub fn load_base_system_prompt(working_dir: Option<&Path>) -> Cow<'static, str> {
    let project_dir = working_dir.unwrap_or(Path::new("."));
    let candidates = [
        Some(project_dir.join(".horon").join("system-prompt.md")),
        crate::storage::horon_agent_dir()
            .ok()
            .map(|dir| dir.join("system-prompt.md")),
    ];
    for path in candidates.into_iter().flatten() {
        horon_agent_perf_counters::record_prompt_source_read();
        // A line about an unreadable file must not become the whole prompt.
        if let Some(content) = checked_read(&path, Some(project_dir), instruction_text::read) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Cow::Owned(trimmed.to_string());
            }
        }
    }
    // Trimmed like a replacement file, so the parts join with one blank line
    // and not two.
    Cow::Borrowed(DEFAULT_SYSTEM_PROMPT.trim_end())
}

/// The base prompt as a one-off build uses it: renamed and followed by the
/// persona section when `[persona] active` names a persona.
pub(super) fn base_system_prompt_parts(working_dir: Option<&Path>) -> Vec<String> {
    let base = load_base_system_prompt(working_dir);
    let persona = crate::persona::resolve(None, working_dir);
    let mut parts = vec![persona.substituted_base(&base).unwrap_or_else(|| base.into_owned())];
    if let Some(section) = persona.section {
        parts.push(section);
    }
    parts
}

/// The static prompt sources that live outside AGENTS.md: the base prompt,
/// native markdown rules, the prompt overlay and the preferred-tools guidance.
///
/// An agent captures them where it captures AGENTS.md (a new or restored
/// session, a cleared conversation, a new working directory), so a request that
/// changed nothing reads no file and an edit made mid-session cannot move the
/// cached prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticPromptSources {
    /// The base prompt as read, kept so a persona switch re-applies without
    /// reading the file again.
    loaded_base: Cow<'static, str>,
    /// The built-in base prompt renamed for the applied persona; `None` keeps
    /// `loaded_base` as it is.
    renamed_base: Option<String>,
    /// The `# Persona` section written right after the base prompt.
    pub(super) persona_section: Option<String>,
    pub(super) rules: (Option<String>, usize),
    pub(super) overlay: (Option<String>, usize),
    pub(super) preferred_tools: (Option<String>, usize),
}

impl StaticPromptSources {
    /// Read the static prompt sources for a main session in `working_dir`.
    pub fn load(working_dir: Option<&Path>) -> Self {
        Self::load_for_session(working_dir, false)
    }

    /// Read the static prompt sources for `(working_dir, is_subagent)`, with
    /// the persona `[persona] active` selects applied in full.
    pub fn load_for_session(working_dir: Option<&Path>, is_subagent: bool) -> Self {
        let persona = crate::persona::resolve(None, working_dir);
        Self::load_with_persona(working_dir, is_subagent, &persona, crate::persona::RenderMode::Full)
    }

    /// Read the static prompt sources and apply an already resolved persona.
    pub fn load_with_persona(
        working_dir: Option<&Path>,
        is_subagent: bool,
        persona: &crate::persona::ResolvedPersona,
        mode: crate::persona::RenderMode,
    ) -> Self {
        let mut sources = Self {
            loaded_base: load_base_system_prompt(working_dir),
            renamed_base: None,
            persona_section: None,
            rules: super::rules_section::load_rules_section(working_dir, is_subagent),
            overlay: load_prompt_overlay_files_from_dir(working_dir),
            preferred_tools: load_preferred_tools_files_from_dir(working_dir),
        };
        sources.apply_persona(persona, mode);
        sources
    }

    /// Apply a persona to the captured sources without reading any file.
    ///
    /// The built-in prompt is renamed; a replaced base prompt is left as the
    /// user wrote it. `NameOnly` drops the persona section.
    pub fn apply_persona(&mut self, persona: &crate::persona::ResolvedPersona, mode: crate::persona::RenderMode) {
        self.renamed_base = persona.substituted_base(&self.loaded_base);
        self.persona_section = match mode {
            crate::persona::RenderMode::Full => persona.section.clone(),
            crate::persona::RenderMode::NameOnly => None,
        };
    }

    /// The base prompt the builder writes.
    pub(super) fn base(&self) -> &str {
        self.renamed_base.as_deref().unwrap_or(&self.loaded_base)
    }

    /// Refresh only the native markdown rules section without re-probing the
    /// base prompt, overlay, or preferred-tools files.
    pub fn reload_rules(&mut self, working_dir: Option<&Path>, is_subagent: bool) {
        self.rules = super::rules_section::load_rules_section(working_dir, is_subagent);
    }
}

fn same_canonical_path(first: &Path, second: &Path) -> bool {
    match (std::fs::canonicalize(first), std::fs::canonicalize(second)) {
        (Ok(first), Ok(second)) => first == second,
        _ => false,
    }
}

pub(crate) fn load_agents_md_files_from_dirs(
    project_dir: &Path,
    global_agents_md: Option<&Path>,
) -> (Option<String>, ContextInfo) {
    let mut contents = vec![];
    let mut info = ContextInfo::default();

    // Load a file if it exists and passes regular-file / restricted_paths checks.
    let load_file = |path: &Path, label: &str| -> Option<(String, usize)> {
        horon_agent_perf_counters::record_prompt_source_read();
        read_context_file(path, Some(project_dir)).map(|content| {
            let content = crate::context_import::expand_context_imports(&content, path, project_dir);
            let formatted = format!("# {}\n\n{}", label, content.trim());
            (formatted, content.len())
        })
    };

    let project_agents_md = project_dir.join("AGENTS.md");
    if let Some((content, size)) = load_file(&project_agents_md, "Project Instructions (AGENTS.md)") {
        info.has_project_agents_md = true;
        info.project_agents_md_chars = size;
        contents.push(content);
    }

    // Canonical file identity handles cwd=$HOME as well as symlinked aliases.
    // If either file is absent or cannot be resolved, loading below remains the
    // source of truth and simply skips unreadable files.
    let global_duplicates_project =
        global_agents_md.is_some_and(|global_agents_md| same_canonical_path(&project_agents_md, global_agents_md));

    if !global_duplicates_project
        && let Some(global_agents_md) = global_agents_md
        && let Some((content, size)) = load_file(global_agents_md, "Global Instructions (~/AGENTS.md)")
    {
        info.has_global_agents_md = true;
        info.global_agents_md_chars = size;
        contents.push(content);
    }

    if contents.is_empty() {
        (None, info)
    } else {
        (Some(contents.join("\n\n")), info)
    }
}

/// Load AGENTS.md files from a specific working directory.
pub fn load_agents_md_files_from_dir(working_dir: Option<&Path>) -> (Option<String>, ContextInfo) {
    if super::discovery::context_files_disabled() {
        return (None, ContextInfo::default());
    }
    let project_dir = working_dir.unwrap_or(Path::new("."));
    let global_agents_md = crate::storage::user_home_path("AGENTS.md").ok();
    load_agents_md_files_from_dirs(project_dir, global_agents_md.as_deref())
}

/// Load optional prompt overlay markdown from ~/.horon/ and ./.horon/
pub(super) fn load_prompt_overlay_files_from_dir(working_dir: Option<&Path>) -> (Option<String>, usize) {
    if super::discovery::rules_disabled() {
        return (None, 0);
    }
    let mut contents = vec![];
    let mut total_chars = 0usize;

    let project_dir = working_dir.unwrap_or(Path::new("."));

    let load_file = |path: &Path, label: &str| -> Option<(String, usize)> {
        horon_agent_perf_counters::record_prompt_source_read();
        read_context_file(path, Some(project_dir)).map(|content| {
            let raw_size = content.len();
            let formatted = format!("# {}\n\n{}", label, content.trim());
            (formatted, raw_size)
        })
    };

    let project_overlay = project_dir.join(".horon").join("prompt-overlay.md");
    if let Some((content, size)) = load_file(&project_overlay, "Project Prompt Overlay (.horon/prompt-overlay.md)") {
        total_chars += size;
        contents.push(content);
    }

    if let Ok(global_overlay) = crate::storage::horon_agent_dir().map(|dir| dir.join("prompt-overlay.md"))
        && !same_canonical_path(&project_overlay, &global_overlay)
    {
        let label = format!(
            "Global Prompt Overlay ({})",
            crate::storage::home_file("prompt-overlay.md")
        );
        if let Some((content, size)) = load_file(&global_overlay, &label) {
            total_chars += size;
            contents.push(content);
        }
    }

    if contents.is_empty() {
        (None, 0)
    } else {
        (Some(contents.join("\n\n")), total_chars)
    }
}

/// Load optional preferred-tool guidance from ~/.horon/ and ./.horon/
pub(super) fn load_preferred_tools_files_from_dir(working_dir: Option<&Path>) -> (Option<String>, usize) {
    if super::discovery::rules_disabled() {
        return (None, 0);
    }
    let mut contents = vec![];
    let mut total_chars = 0usize;

    let project_dir = working_dir.unwrap_or(Path::new("."));

    let load_file = |path: &Path, label: &str| -> Option<(String, usize)> {
        horon_agent_perf_counters::record_prompt_source_read();
        read_context_file(path, Some(project_dir)).map(|content| {
            let raw_size = content.len();
            let formatted = format!("# {}\n\n{}", label, content.trim());
            (formatted, raw_size)
        })
    };

    let project_preferred_tools = project_dir.join(".horon").join("preferred-tools.md");
    if let Some((content, size)) = load_file(
        &project_preferred_tools,
        "Project Preferred Tools (.horon/preferred-tools.md)",
    ) {
        total_chars += size;
        contents.push(content);
    }

    if let Ok(global_preferred_tools) = crate::storage::horon_agent_dir().map(|dir| dir.join("preferred-tools.md"))
        && !same_canonical_path(&project_preferred_tools, &global_preferred_tools)
    {
        let label = format!(
            "Global Preferred Tools ({})",
            crate::storage::home_file("preferred-tools.md")
        );
        if let Some((content, size)) = load_file(&global_preferred_tools, &label) {
            total_chars += size;
            contents.push(content);
        }
    }

    if contents.is_empty() {
        (None, 0)
    } else {
        (Some(contents.join("\n\n")), total_chars)
    }
}
