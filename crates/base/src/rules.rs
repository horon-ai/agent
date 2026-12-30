//! Native markdown rules discovered from project and user rule directories.
//!
//! Discovery scans only frontmatter and caches parsed candidates behind
//! [`FileStamp`] checks (`overlay_cache`). Rule markdown bodies stay on disk
//! until [`Rule::body`] is called and are reused across clones while the file's
//! [`FileStamp`] is unchanged.

use crate::skill::FileStamp;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

mod filter;
pub(crate) mod frontmatter;
mod overlay_cache;
mod sources;

pub use filter::{RULES_ALLOW_ENV, parse_patterns};

type BodyCache = Arc<Mutex<Option<(FileStamp, Arc<str>)>>>;

const MAX_SESSION_ROLES: usize = 1024;

/// One discovered markdown rule.
#[derive(Debug, Clone)]
pub struct Rule {
    pub name: String,
    pub description: Option<String>,
    pub globs: Vec<String>,
    pub always_apply: bool,
    pub agents: Vec<String>,
    pub source_id: &'static str,
    pub path: PathBuf,
    body: BodyCache,
}

impl Rule {
    /// Load or return the cached frontmatter-stripped body of this rule.
    ///
    /// When the file's [`FileStamp`] matches the cached copy, returns an
    /// `Arc::clone` with zero file reads.
    pub fn body(&self) -> anyhow::Result<Arc<str>> {
        match crate::restricted_paths::check_context_file(&self.path, None) {
            crate::restricted_paths::ContextFileCheck::Allowed | crate::restricted_paths::ContextFileCheck::Missing => {
            }
            crate::restricted_paths::ContextFileCheck::NotRegularFile => {
                anyhow::bail!("rule {} is not a regular file", self.path.display());
            }
            crate::restricted_paths::ContextFileCheck::Restricted(pattern) => {
                anyhow::bail!(
                    "rule {} matches [tools] restricted_paths '{pattern}'",
                    self.path.display()
                );
            }
        }
        let stamp = FileStamp::capture(&self.path)?;
        {
            let guard = self.body.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((cached_stamp, cached_body)) = guard.as_ref()
                && *cached_stamp == stamp
            {
                return Ok(Arc::clone(cached_body));
            }
        }

        let content = crate::prompt::instruction_text::read_or_say(&self.path)?;
        let parsed_body: Arc<str> = Arc::from(frontmatter::body_of(&content));
        let mut guard = self.body.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((cached_stamp, cached_body)) = guard.as_ref()
            && *cached_stamp == stamp
        {
            return Ok(Arc::clone(cached_body));
        }
        *guard = Some((stamp, Arc::clone(&parsed_body)));
        Ok(parsed_body)
    }
}

/// Snapshot of effective rules resolved for one workspace and session role.
#[derive(Debug, Default, Clone)]
pub struct RuleRegistry {
    rules: Vec<Rule>,
}

impl RuleRegistry {
    /// Discover effective rules for `working_dir` and `is_subagent`.
    pub fn load(working_dir: Option<&Path>, is_subagent: bool) -> Self {
        Self {
            rules: effective_for_session(working_dir, is_subagent),
        }
    }

    /// Discover effective rules for `working_dir` using the registered role of `session_id`.
    pub fn load_for_session(working_dir: Option<&Path>, session_id: &str) -> Self {
        Self::load(working_dir, session_is_subagent(session_id))
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn into_rules(self) -> Vec<Rule> {
        self.rules
    }

    pub fn get(&self, name: &str) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.name == name)
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedRule {
    pub(crate) rule: Rule,
    pub(crate) enabled: bool,
}

fn parse_candidate(
    path: &Path,
    working_dir: Option<&Path>,
    source_id: &'static str,
    kind: sources::EntryKind,
) -> std::io::Result<Option<ParsedRule>> {
    if let Some(pattern) = crate::restricted_paths::restricted_path_match(path, working_dir) {
        crate::logging::warn(&format!(
            "Rules: skipping {} matching [tools] restricted_paths '{pattern}'",
            path.display()
        ));
        return Ok(None);
    }
    let meta = frontmatter::read_meta(path)?;
    let (name, always_apply) = match kind {
        sources::EntryKind::Sticky(sticky_name) => (sticky_name.to_string(), true),
        sources::EntryKind::Dir => {
            let resolved_name = match meta.name {
                Some(raw_name) => {
                    if !sources::valid_name(&raw_name) {
                        crate::logging::debug(&format!(
                            "Rules: skipping {} with invalid frontmatter name {:?}",
                            path.display(),
                            raw_name
                        ));
                        return Ok(None);
                    }
                    raw_name
                }
                None => {
                    let Some(stem_name) = sources::rule_name(path) else {
                        crate::logging::debug(&format!("Rules: skipping {} with invalid file stem", path.display()));
                        return Ok(None);
                    };
                    stem_name
                }
            };
            (resolved_name, meta.always_apply)
        }
    };

    Ok(Some(ParsedRule {
        rule: Rule {
            name,
            description: meta.description,
            globs: meta.globs,
            always_apply,
            agents: meta.agents,
            source_id,
            path: path.to_path_buf(),
            body: Arc::new(Mutex::new(None)),
        },
        enabled: meta.enabled,
    }))
}

struct SessionRoleEntry {
    is_subagent: bool,
    last_used: u64,
}

static SESSION_ROLES: LazyLock<Mutex<HashMap<String, SessionRoleEntry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn role_tick() -> u64 {
    static TICK: AtomicU64 = AtomicU64::new(0);
    TICK.fetch_add(1, Ordering::Relaxed)
}

/// Record whether `session_id` belongs to a subagent (`"sub"`) or main session (`"main"`).
pub fn register_session_role(session_id: &str, is_subagent: bool) {
    if session_id.is_empty() {
        return;
    }
    let mut roles = SESSION_ROLES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    roles.insert(
        session_id.to_string(),
        SessionRoleEntry {
            is_subagent,
            last_used: role_tick(),
        },
    );
    while roles.len() > MAX_SESSION_ROLES {
        let Some(oldest) = roles
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        roles.remove(&oldest);
    }
}

/// Whether `session_id` was registered as a subagent session (`false` when unknown or empty).
pub fn session_is_subagent(session_id: &str) -> bool {
    if session_id.is_empty() {
        return false;
    }
    let mut roles = SESSION_ROLES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = roles.get_mut(session_id) {
        entry.last_used = role_tick();
        entry.is_subagent
    } else {
        false
    }
}

fn log_disabled_omp_user_once(omp_user: bool) {
    static NOTICED: AtomicBool = AtomicBool::new(false);
    if omp_user || NOTICED.swap(true, Ordering::Relaxed) {
        return;
    }
    let dir_present =
        crate::storage::user_home_path(".omp/agent/rules").is_ok_and(|dir| !sources::rule_files(&dir).is_empty());
    let sticky_present = crate::storage::user_home_path(".omp/agent/RULES.md").is_ok_and(|path| path.is_file());
    if dir_present || sticky_present {
        crate::logging::debug(
            "Rules: skipping ~/.omp/agent/rules unless `[rules] omp_user = true` is set in config.toml",
        );
    }
}

/// Effective rules for `(working_dir, is_subagent)` in discovery precedence order.
pub fn effective_for_session(working_dir: Option<&Path>, is_subagent: bool) -> Vec<Rule> {
    effective_for_session_inner(working_dir, is_subagent, false)
}

/// Effective glob-scoped directory rules for `(working_dir, is_subagent)`.
///
/// Omits sticky `RULES.md` files (which are always `always_apply = true` and
/// have no path globs), avoiding unnecessary stat calls on file read/write hot
/// paths.
pub fn effective_glob_rules_for_session(working_dir: Option<&Path>, is_subagent: bool) -> Vec<Rule> {
    effective_for_session_inner(working_dir, is_subagent, true)
}

fn effective_for_session_inner(working_dir: Option<&Path>, is_subagent: bool, dirs_only: bool) -> Vec<Rule> {
    if filter::disabled() {
        return Vec::new();
    }

    let omp_user = crate::config::config().rules.omp_user;
    log_disabled_omp_user_once(omp_user);

    let candidates = if dirs_only {
        overlay_cache::dir_candidates(working_dir, omp_user)
    } else {
        overlay_cache::candidates(working_dir, omp_user)
    };
    let role = if is_subagent { "sub" } else { "main" };
    let allow = filter::allow_list();

    let mut seen = HashSet::with_capacity(candidates.len());
    let mut out = Vec::with_capacity(candidates.len());

    for candidate in candidates.iter() {
        if !seen.insert(candidate.rule.name.as_str()) {
            continue;
        }
        if !candidate.enabled {
            continue;
        }
        if !candidate.rule.agents.is_empty()
            && !candidate
                .rule
                .agents
                .iter()
                .any(|pattern| filter::matches(&pattern.to_ascii_lowercase(), role))
        {
            continue;
        }
        if let Some(patterns) = &allow
            && !filter::allows(patterns, &candidate.rule.name)
        {
            continue;
        }
        out.push(candidate.rule.clone());
    }

    out
}

/// Display labels of rule sources that currently hold rule files for `working_dir`.
pub fn present_sources(working_dir: Option<&Path>) -> Vec<String> {
    let omp_user = crate::config::config().rules.omp_user;
    sources::resolve(working_dir, omp_user)
        .into_iter()
        .filter(|source| match source.kind {
            sources::EntryKind::Dir => !sources::rule_files(&source.path).is_empty(),
            sources::EntryKind::Sticky(_) => source.path.is_file(),
        })
        .map(|source| source.label.into_owned())
        .collect()
}
