//! Where rule files come from: one table, read in precedence order.
//!
//! Every project row outranks every user row, and within a level horon-agent's
//! own directory outranks the shared `.agents` convention, which outranks
//! `omp`'s. A name is claimed by the first row that offers it, so a project
//! rule replaces a user rule of the same name, as in `omp`.
//!
//! `RULES.md` is a sticky rule: it always applies, under the name `RULES` in
//! the user's home and `RULES@project` in a workspace, so both can coexist.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// Whether an entry is a directory of rule files or one sticky `RULES.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum EntryKind {
    Dir,
    /// A sticky file, always applied under this name.
    Sticky(&'static str),
}

#[derive(Debug, Clone, Copy)]
enum Base {
    /// Relative to the workspace root, or the process cwd without one.
    Project,
    /// Relative to horon-agent's own home (`~/.horon`, or `HORON_HOME`).
    AgentHome,
    /// Relative to the user's home, sandboxed under `HORON_HOME/external`.
    UserHome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Switch {
    Always,
    /// `[rules] omp_user`.
    OmpUser,
}

struct Entry {
    base: Base,
    relative: &'static str,
    label: &'static str,
    kind: EntryKind,
}

struct Row {
    id: &'static str,
    entries: &'static [Entry],
    switch: Switch,
}

const fn dir(base: Base, relative: &'static str, label: &'static str) -> Entry {
    Entry {
        base,
        relative,
        label,
        kind: EntryKind::Dir,
    }
}

const fn sticky(base: Base, relative: &'static str, label: &'static str, name: &'static str) -> Entry {
    Entry {
        base,
        relative,
        label,
        kind: EntryKind::Sticky(name),
    }
}

/// Every source, in precedence order: project rows first, then user rows,
/// each level from the highest priority down.
const ROWS: &[Row] = &[
    Row {
        id: "horon-agent",
        entries: &[
            dir(Base::Project, ".horon/rules", ".horon/rules"),
            sticky(Base::Project, ".horon/RULES.md", ".horon/RULES.md", "RULES@project"),
        ],
        switch: Switch::Always,
    },
    Row {
        id: "agents",
        entries: &[
            dir(Base::Project, ".agents/rules", ".agents/rules"),
            dir(Base::Project, ".agent/rules", ".agent/rules"),
        ],
        switch: Switch::Always,
    },
    Row {
        id: "omp",
        entries: &[
            dir(Base::Project, ".omp/rules", ".omp/rules"),
            sticky(Base::Project, ".omp/RULES.md", ".omp/RULES.md", "RULES@project"),
        ],
        switch: Switch::Always,
    },
    Row {
        id: "horon-agent",
        entries: &[
            dir(Base::AgentHome, "rules", "~/.horon/rules"),
            sticky(Base::AgentHome, "RULES.md", "~/.horon/RULES.md", "RULES"),
        ],
        switch: Switch::Always,
    },
    Row {
        id: "agents",
        entries: &[
            dir(Base::UserHome, ".agents/rules", "~/.agents/rules"),
            dir(Base::UserHome, ".agent/rules", "~/.agent/rules"),
        ],
        switch: Switch::Always,
    },
    Row {
        id: "omp",
        entries: &[
            dir(Base::UserHome, ".omp/agent/rules", "~/.omp/agent/rules"),
            sticky(Base::UserHome, ".omp/agent/RULES.md", "~/.omp/agent/RULES.md", "RULES"),
        ],
        switch: Switch::OmpUser,
    },
];

/// One entry resolved to a concrete path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourcePath {
    pub(super) id: &'static str,
    pub(super) label: Cow<'static, str>,
    pub(super) path: PathBuf,
    pub(super) kind: EntryKind,
}

/// The entries to read for `working_dir`, in precedence order.
///
/// When `dirs_only` is true, sticky `RULES.md` entries (which always have
/// `always_apply = true` and no globs) are omitted so glob-only lookups do not
/// stat them.
///
/// An entry whose path cannot be named (no home directory, for example) drops
/// only itself: the other sources still hold usable rules.
pub(super) fn resolve(working_dir: Option<&Path>, omp_user: bool) -> Vec<SourcePath> {
    resolve_filtered(working_dir, omp_user, false)
}

pub(super) fn resolve_dirs_only(working_dir: Option<&Path>, omp_user: bool) -> Vec<SourcePath> {
    resolve_filtered(working_dir, omp_user, true)
}

fn resolve_filtered(working_dir: Option<&Path>, omp_user: bool, dirs_only: bool) -> Vec<SourcePath> {
    let agent_home = crate::storage::horon_agent_dir();
    let mut paths = Vec::with_capacity(if dirs_only { 7 } else { 10 });
    for row in ROWS {
        if row.switch == Switch::OmpUser && !omp_user {
            continue;
        }
        for entry in row.entries {
            if dirs_only && !matches!(entry.kind, EntryKind::Dir) {
                continue;
            }
            let resolved = match entry.base {
                Base::Project => Ok(match working_dir {
                    Some(root) => root.join(entry.relative),
                    None => PathBuf::from(entry.relative),
                }),
                Base::AgentHome => match &agent_home {
                    Ok(home) => Ok(home.join(entry.relative)),
                    Err(error) => Err(anyhow::anyhow!("{error}")),
                },
                Base::UserHome => crate::storage::user_home_path(entry.relative),
            };
            let label = match entry.base {
                Base::AgentHome => Cow::Owned(crate::storage::home_file(entry.relative)),
                Base::Project | Base::UserHome => Cow::Borrowed(entry.label),
            };
            match resolved {
                Ok(path) => paths.push(SourcePath {
                    id: row.id,
                    label,
                    path,
                    kind: entry.kind,
                }),
                Err(error) => crate::logging::debug(&format!("Rules: source path unavailable: {error}")),
            }
        }
    }
    paths
}

/// Whether `path` ends with `.md` or `.mdc` (case-insensitive).
pub(super) fn has_rule_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("mdc"))
}

/// The rule files directly inside `dir` (`.md` and `.mdc`), sorted by path so
/// the same directory always yields the same order.
pub(super) fn rule_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && has_rule_extension(path))
        .collect();
    files.sort();
    files
}

/// The rule name of a file: its stem, refused when it holds a character that
/// cannot appear in `rule://<name>`.
pub(super) fn rule_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    valid_name(stem).then(|| stem.to_string())
}

/// Letters, digits, `-`, `_`, `.` and `@`: what a `rule://` reference and a
/// `--rules` pattern can both spell.
pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '@'))
}
