//! Shared `[tools] restricted_paths` matching and regular-file guards for
//! prompt, rule, skill, context-import, and tool-approval paths.
//!
//! Keeping pattern compilation and realpath resolution in `horon-agent-base`
//! lets both the prompt/context loaders (`AGENTS.md`, `@import`, native and
//! foreign rules, skills) and `horon-agent-app-core`'s approval/tool gates
//! enforce the exact same restriction set from one implementation.

use crate::config::config;
use horon_agent_core::names::composed;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

static WARNED_RESTRICTED_PATTERN: AtomicBool = AtomicBool::new(false);

type CompiledRestricted = Result<Arc<[crate::globs::Globs]>, usize>;

struct RestrictedPatternCache {
    key: Vec<String>,
    compiled: CompiledRestricted,
}

static RESTRICTED_PATTERN_CACHE: LazyLock<RwLock<Option<RestrictedPatternCache>>> = LazyLock::new(|| RwLock::new(None));

/// Outcome of checking whether a filesystem path is safe to read as a
/// workspace/user context, rule, or skill file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextFileCheck {
    /// Regular file that does not match `[tools] restricted_paths`.
    Allowed,
    /// Path does not exist or cannot be stat'd.
    Missing,
    /// Path resolves to a directory, named pipe (FIFO), socket, or device node.
    NotRegularFile,
    /// Path (raw, relative, or realpath) matches a `[tools] restricted_paths` pattern.
    Restricted(String),
}

/// Check whether `path` is a regular file outside `[tools] restricted_paths`.
///
/// Costs a single `stat` syscall in the default configuration where
/// `restricted_paths` is empty, matching `Path::exists()` / `Path::is_file()`
/// with zero heap allocation while preventing hangs on FIFOs/devices and
/// silent secret injection through symlinks or `@import` directives.
pub fn check_context_file(path: &Path, working_dir: Option<&Path>) -> ContextFileCheck {
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => return ContextFileCheck::NotRegularFile,
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return ContextFileCheck::Missing,
        Err(error) => {
            crate::logging::debug(&format!("restricted_paths: cannot stat {}: {error}", path.display()));
            return ContextFileCheck::Missing;
        }
    }
    match restricted_path_match(path, working_dir) {
        Some(pattern) => ContextFileCheck::Restricted(pattern),
        None => ContextFileCheck::Allowed,
    }
}

/// Read raw bytes only when `path` resolves to a regular file so named pipes
/// (FIFOs), sockets, and device nodes fail immediately instead of blocking.
pub fn read_regular_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    std::fs::read(path)
}

/// Read UTF-8 text only when `path` resolves to a regular file so named pipes
/// (FIFOs), sockets, and device nodes fail immediately instead of blocking.
pub fn read_regular_file(path: &Path) -> std::io::Result<String> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    std::fs::read_to_string(path)
}

/// Refuse an existing non-regular target (FIFO, socket, device, directory)
/// before a CLI command opens it for writing so exports never block on a pipe.
pub fn refuse_special_output(path: &Path) -> std::io::Result<()> {
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Resolve `path` to its real filesystem target, following symlinks even when
/// the final target or suffix does not exist yet (dangling symlink or new file).
pub fn resolve_target_realpath(path: &Path) -> std::io::Result<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(path) {
        return Ok(real);
    }

    let mut queue: VecDeque<OsString> = VecDeque::new();
    let mut resolved = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir()?
    };
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => queue.push_back(OsString::from("..")),
            Component::Normal(part) => queue.push_back(part.to_os_string()),
        }
    }
    let mut symlinks = 0usize;
    while let Some(part) = queue.pop_front() {
        if part == "." || part.is_empty() {
            continue;
        }
        if part == ".." {
            resolved.pop();
            continue;
        }
        resolved.push(&part);
        match std::fs::symlink_metadata(&resolved) {
            Ok(meta) if horon_agent_platform::fs::is_path_link(&meta) => {
                symlinks += 1;
                if symlinks > 40 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "too many levels of symbolic links",
                    ));
                }
                let target = std::fs::read_link(&resolved)?;
                if target.is_absolute() {
                    resolved = PathBuf::new();
                } else {
                    resolved.pop();
                }
                let mut next = VecDeque::new();
                for c in target.components() {
                    match c {
                        Component::Prefix(p) => resolved.push(p.as_os_str()),
                        Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
                        Component::CurDir => {}
                        Component::ParentDir => next.push_back(OsString::from("..")),
                        Component::Normal(seg) => next.push_back(seg.to_os_string()),
                    }
                }
                while let Some(seg) = queue.pop_front() {
                    next.push_back(seg);
                }
                queue = next;
            }
            Ok(_) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(err) => return Err(err),
        }
    }
    let mut existing = resolved.as_path();
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(mut canon) => {
                for part in suffix.into_iter().rev() {
                    canon.push(part);
                }
                return Ok(canon);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                let Some(parent) = existing.parent() else {
                    return Ok(resolved);
                };
                if let Some(name) = existing.file_name() {
                    suffix.push(name.to_os_string());
                }
                existing = parent;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Whether one filesystem `path` (raw, workspace-relative, or realpath) matches
/// `[tools] restricted_paths`.
///
/// Zero-allocation fast path when `[tools] restricted_paths` is empty.
pub fn restricted_path_match(path: &Path, working_dir: Option<&Path>) -> Option<String> {
    let configured = &config().tools.restricted_paths;
    if configured.is_empty() {
        return None;
    }
    let mut candidates = vec![path.to_string_lossy().into_owned()];
    if let Some(base) = working_dir
        && let Ok(rel) = path.strip_prefix(base)
    {
        candidates.push(rel.to_string_lossy().into_owned());
    }
    if let Some(target) = canonical_target(path) {
        candidates.push(target.to_string_lossy().into_owned());
        if let Some(base) = working_dir.and_then(canonical_target)
            && let Ok(rel) = target.strip_prefix(&base)
        {
            candidates.push(rel.to_string_lossy().into_owned());
        }
    }
    restricted_candidates_match(configured, &candidates)
}

/// Whether a walk left something out for `[tools] restricted_paths`.
///
/// An answer that only says "nothing" reads as nothing being there, so it says
/// this too. The names stay out of it.
pub struct Withheld {
    active: bool,
    hit: AtomicBool,
}

impl Default for Withheld {
    fn default() -> Self {
        Self::new()
    }
}

impl Withheld {
    /// Snapshot whether `[tools] restricted_paths` has any configured patterns.
    pub fn new() -> Self {
        Self {
            active: !config().tools.restricted_paths.is_empty(),
            hit: AtomicBool::new(false),
        }
    }

    /// Whether `[tools] restricted_paths` is non-empty for this walk.
    pub fn active(&self) -> bool {
        self.active
    }

    /// Whether at least one path was withheld during this walk.
    pub fn any(&self) -> bool {
        self.hit.load(Ordering::Relaxed)
    }

    /// Whether `path` is one to leave out.
    pub fn covers(&self, path: &Path, working_dir: Option<&Path>) -> bool {
        if !self.active {
            return false;
        }
        let covered = restricted_path_match(path, working_dir).is_some();
        if covered {
            self.hit.store(true, Ordering::Relaxed);
        }
        covered
    }

    /// The line that ends the answer, or nothing.
    pub fn note(&self) -> &'static str {
        if self.any() {
            "\nFiles that match `restricted_paths` were left out; name one by its path to ask for it."
        } else {
            ""
        }
    }
}

/// Match `candidates` against `configured` restricted path patterns, returning
/// the first pattern that matches (or the first unparseable pattern, failing
/// closed so a typo never disables restrictions).
pub fn restricted_candidates_match(configured: &[String], candidates: &[String]) -> Option<String> {
    if configured.is_empty() || candidates.is_empty() {
        return None;
    }
    let patterns = match compile_restricted(configured) {
        Ok(patterns) => patterns,
        Err(index) => return Some(configured[index].clone()),
    };
    // A name reads the same whether the disk stores its letters whole or not.
    let candidates: Vec<String> = candidates.iter().map(|path| composed(path).into_owned()).collect();
    patterns.iter().enumerate().find_map(|(index, pattern)| {
        pattern
            .any(|one| matches_any(one, &candidates))
            .then(|| configured[index].clone())
    })
}

fn canonical_target(path: &Path) -> Option<PathBuf> {
    match resolve_target_realpath(path) {
        Ok(target) => Some(target),
        Err(error) => {
            crate::logging::debug(&format!(
                "restricted_paths: could not resolve {}: {error}",
                path.display()
            ));
            None
        }
    }
}

/// Whether `pattern` matches one of `candidates`.
///
/// A pattern with no path separator also matches a candidate's file name, so
/// `secrets.env` covers `/srv/app/secrets.env` the way a reader of the config
/// would expect.
fn matches_any(pattern: &glob::Pattern, candidates: &[String]) -> bool {
    let names_only = !has_separator(pattern.as_str());
    candidates.iter().any(|candidate| {
        if pattern.matches(candidate) || pattern.matches_path(Path::new(candidate)) {
            return true;
        }
        names_only
            && Path::new(candidate)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| pattern.matches(name))
    })
}

/// A pattern that starts with `~/` covers the home directory, whichever way a
/// call spells the path.
fn with_home(pattern: &str) -> std::borrow::Cow<'_, str> {
    match (pattern.strip_prefix("~/"), horon_agent_platform::paths::home_dir()) {
        (Some(rest), Some(home)) => {
            let home = glob::Pattern::escape(&home.to_string_lossy());
            format!("{home}{}{rest}", std::path::MAIN_SEPARATOR).into()
        }
        _ => pattern.into(),
    }
}

fn has_separator(pattern: &str) -> bool {
    pattern.contains('/') || pattern.contains(std::path::MAIN_SEPARATOR)
}

/// Compile the configured patterns, reporting the first that cannot be parsed.
///
/// Cached by the configured slice so unchanged `[tools] restricted_paths` are
/// not recompiled on every check.
fn compile_restricted(configured: &[String]) -> CompiledRestricted {
    if let Some(cached) = RESTRICTED_PATTERN_CACHE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        && cached.key.as_slice() == configured
    {
        return cached.compiled.clone();
    }
    let mut patterns = Vec::with_capacity(configured.len());
    let mut compiled = Ok(Arc::<[crate::globs::Globs]>::from([]));
    let mut failed = false;
    for (index, pattern) in configured.iter().enumerate() {
        match crate::globs::Globs::new_with(pattern, |alt| composed(&with_home(alt)).into_owned()) {
            Ok(pattern) => patterns.push(pattern),
            Err(error) => {
                if !WARNED_RESTRICTED_PATTERN.swap(true, Ordering::Relaxed) {
                    crate::logging::warn(&format!(
                        "[approval-grants] restricted path pattern {pattern:?} is invalid ({error}); \
                         every path will ask"
                    ));
                }
                compiled = Err(index);
                failed = true;
                break;
            }
        }
    }
    if !failed {
        compiled = Ok(Arc::from(patterns));
    }
    *RESTRICTED_PATTERN_CACHE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(RestrictedPatternCache {
        key: configured.to_vec(),
        compiled: compiled.clone(),
    });
    compiled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_pattern_covers_the_path_a_call_resolves_to() {
        let home = horon_agent_platform::paths::home_dir().expect("home");
        let configured = ["~/.ssh/**".to_string()];
        let key = home.join(".ssh").join("id_ed25519").to_string_lossy().into_owned();
        assert_eq!(
            restricted_candidates_match(&configured, &[key]).as_deref(),
            Some("~/.ssh/**")
        );
        let other = home.join("ssh.md").to_string_lossy().into_owned();
        assert_eq!(restricted_candidates_match(&configured, &[other]), None);

        let configured = ["**/*.{pem,key}".to_string()];
        for path in ["/srv/tls/site.key", "/srv/site.pem"] {
            assert!(restricted_candidates_match(&configured, &[path.to_string()]).is_some());
        }
        assert_eq!(
            restricted_candidates_match(&configured, &["/srv/keys.md".to_string()]),
            None
        );

        // `~/` inside brace alternatives must expand to `$HOME` on every arm.
        let home_braces = ["{~/.ssh/**,~/.aws/**}".to_string()];
        let ssh_key = home.join(".ssh").join("id_ed25519").to_string_lossy().into_owned();
        let aws_creds = home.join(".aws").join("credentials").to_string_lossy().into_owned();
        assert_eq!(
            restricted_candidates_match(&home_braces, &[ssh_key]).as_deref(),
            Some("{~/.ssh/**,~/.aws/**}")
        );
        assert_eq!(
            restricted_candidates_match(&home_braces, &[aws_creds]).as_deref(),
            Some("{~/.ssh/**,~/.aws/**}")
        );

        // Character classes with `{,}` stay valid (never fail closed), while >256 alternatives fail closed.
        let class_pat = ["file[{,}]bar".to_string()];
        assert!(restricted_candidates_match(&class_pat, &["/tmp/file,bar".to_string()]).is_some());
        assert_eq!(
            restricted_candidates_match(&class_pat, &["/tmp/unrelated.txt".to_string()]),
            None
        );
        let too_many = ["{a,b}".repeat(9)];
        assert_eq!(
            restricted_candidates_match(&too_many, &["/tmp/anything.txt".to_string()]).as_deref(),
            Some(too_many[0].as_str())
        );

        // The same name with its letters whole and in pieces.
        let (whole, pieces) = (
            "비밀.txt".to_string(),
            "\u{1107}\u{1175}\u{1106}\u{1175}\u{11af}.txt".to_string(),
        );
        for (pattern, path) in [(&whole, &pieces), (&pieces, &whole)] {
            assert_eq!(
                restricted_candidates_match(std::slice::from_ref(pattern), std::slice::from_ref(path)).as_ref(),
                Some(pattern)
            );
        }
    }
}
