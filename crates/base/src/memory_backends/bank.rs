//! Stable project root, worktree-shared bank slug, and directory helpers.
//!
//! Git worktrees created from the same repository resolve to the primary git
//! checkout root so `sharpshooter`, `mnemopi`, `local`, and `hindsight` share
//! project memory across worktrees without spawning a `git` subprocess.

use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

/// Resolved project identity for memory bank scoping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectIdentity {
    /// Primary repository root (shared across git worktrees), or canonical cwd.
    pub primary_root: PathBuf,
    /// Original working directory before worktree normalization.
    pub raw_cwd: PathBuf,
    /// Lowercase sanitized directory basename (e.g. `agent`), fallback `default`.
    pub label: String,
    /// Stable filesystem-safe project bank slug (`<label>-<sha256_12>`).
    pub bank_slug: String,
    /// Working-directory-only bank slug (for Mnemopi migration discovery).
    pub cwd_only_slug: String,
}

impl ProjectIdentity {
    pub fn from_working_dir(working_dir: Option<&str>) -> Self {
        let raw = match working_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        let canonical_raw = std::fs::canonicalize(&raw).unwrap_or_else(|_| normalize_lexical(&raw));
        let primary_root = resolve_primary_git_root(&canonical_raw).unwrap_or_else(|| canonical_raw.clone());
        let label = sanitize_label(primary_root.file_name().and_then(|n| n.to_str()).unwrap_or("default"));
        let hash = short_sha256(&primary_root.to_string_lossy(), 12);
        let cwd_hash = short_sha256(&canonical_raw.to_string_lossy(), 12);
        let cwd_label = sanitize_label(canonical_raw.file_name().and_then(|n| n.to_str()).unwrap_or("default"));
        Self {
            primary_root,
            raw_cwd: canonical_raw,
            bank_slug: format!("{label}-{hash}"),
            cwd_only_slug: format!("{cwd_label}-{cwd_hash}"),
            label,
        }
    }
}

/// Sanitize a path basename or bank token to lowercase `[a-z0-9_-]`.
pub fn sanitize_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '-' || lower == '_' {
            out.push(lower);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed
    }
}

pub fn short_sha256(input: &str, hex_len: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let digest = Sha256::digest(input.as_bytes());
    let target_len = hex_len.min(digest.len() * 2);
    let byte_count = target_len.div_ceil(2);
    let mut hex = String::with_capacity(byte_count * 2);
    for &byte in &digest[..byte_count] {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0f) as usize] as char);
    }
    hex.truncate(target_len);
    hex
}

/// Resolve the main checkout root when `start` is inside a git repository or linked worktree.
fn resolve_primary_git_root(start: &Path) -> Option<PathBuf> {
    git_layout(start).map(|(root, _)| root)
}

/// Resolve the checkout root and its common `.git` directory (shared by worktrees).
fn git_layout(start: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut cursor = Some(start);
    while let Some(dir) = cursor {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some((dir.to_path_buf(), dot_git));
        }
        if dot_git.is_file() {
            if let Ok(text) = crate::restricted_paths::read_regular_file(&dot_git)
                && let Some(raw_gitdir) = text
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("gitdir:"))
                    .map(str::trim)
            {
                let gitdir = if Path::new(raw_gitdir).is_absolute() {
                    PathBuf::from(raw_gitdir)
                } else {
                    normalize_lexical(&dir.join(raw_gitdir))
                };
                // Linked worktree gitdir contains a `commondir` file pointing to main `.git`.
                let commondir_file = gitdir.join("commondir");
                if let Ok(common_rel) = crate::restricted_paths::read_regular_file(&commondir_file) {
                    let common_rel = common_rel.trim();
                    let common_git = if Path::new(common_rel).is_absolute() {
                        PathBuf::from(common_rel)
                    } else {
                        normalize_lexical(&gitdir.join(common_rel))
                    };
                    if let Some(repo_root) = common_git.parent() {
                        let canonical =
                            std::fs::canonicalize(repo_root).unwrap_or_else(|_| normalize_lexical(repo_root));
                        return Some((canonical.clone(), canonical.join(".git")));
                    }
                }
                // Fallback: `<repo>/.git/worktrees/<name>` -> parent of `.git`.
                if let Some(worktrees_dir) = gitdir.parent()
                    && worktrees_dir.file_name().and_then(|n| n.to_str()) == Some("worktrees")
                    && let Some(dot_git_dir) = worktrees_dir.parent()
                    && let Some(repo_root) = dot_git_dir.parent()
                {
                    let canonical = std::fs::canonicalize(repo_root).unwrap_or_else(|_| normalize_lexical(repo_root));
                    return Some((canonical.clone(), canonical.join(".git")));
                }
            }
            return Some((dir.to_path_buf(), dir.join(".git")));
        }
        cursor = dir.parent();
    }
    None
}

/// Stable project key for a checkout's `origin` remote, identical across machines,
/// clones and worktrees regardless of the transport used to clone it.
///
/// Returns `None` when the checkout has no git directory or no `origin` URL; the
/// caller then falls back to the path-derived [`ProjectIdentity::bank_slug`].
pub fn git_remote_project_key(primary_root: &Path) -> Option<String> {
    let (_, common_git) = git_layout(primary_root)?;
    let config_path = common_git.join("config");
    let config = match crate::restricted_paths::read_regular_file(&config_path) {
        Ok(config) => config,
        Err(err) => {
            crate::logging::debug(&format!(
                "memory_backends::bank: cannot read {}: {err}; using the path-derived project key",
                config_path.display()
            ));
            return None;
        }
    };
    let mut in_origin = false;
    for line in config.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_origin = trimmed.eq_ignore_ascii_case("[remote \"origin\"]");
            continue;
        }
        if in_origin
            && let Some((key, value)) = trimmed.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
            && let Some(identity) = normalize_git_remote_url(value.trim())
        {
            let repo = sanitize_label(identity.rsplit('/').next().unwrap_or(identity.as_str()));
            return Some(format!("{repo}-{}", short_sha256(&identity, 12)));
        }
    }
    None
}

/// Normalize a git remote URL to `host/path` so the same repository cloned over
/// SSH, HTTPS or `git://` resolves to one identity. Local paths return `None`.
fn normalize_git_remote_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let without_suffix = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let authority_path = match without_suffix.split_once("://") {
        Some((_, rest)) => rest.to_string(),
        None => match without_suffix.split_once(':') {
            Some((left, right)) if !left.contains('/') && !left.contains('\\') => format!("{left}/{right}"),
            _ => without_suffix.to_string(),
        },
    };
    let no_user = authority_path
        .rsplit_once('@')
        .map(|(_, rest)| rest)
        .unwrap_or(authority_path.as_str());
    let (host, path) = no_user.split_once('/')?;
    let host = host.split(':').next().unwrap_or(host).trim().to_ascii_lowercase();
    let path = path.trim_matches('/').trim_end_matches(".git").to_ascii_lowercase();
    if host.is_empty() || path.is_empty() || host.starts_with('.') || host.starts_with('~') || path.contains('\\') {
        return None;
    }
    Some(format!("{host}/{path}"))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut stack = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(stack.last(), Some(Component::RootDir | Component::Prefix(_))) {
                    stack.pop();
                }
            }
            other => stack.push(other),
        }
    }
    stack.into_iter().collect()
}

/// Root directory for omp pluggable memory backends (`$HORON_HOME/memories`).
pub fn memories_root_dir() -> anyhow::Result<PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join("memories"))
}

/// Root directory for durable Hindsight outbox files (`$HORON_HOME/hindsight-outbox`).
pub fn hindsight_outbox_root_dir() -> anyhow::Result<PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join("hindsight-outbox"))
}

/// Atomically write UTF-8 text to `path` via sibling temp file + rename.
pub fn write_atomic(path: &Path, contents: &str) -> anyhow::Result<()> {
    let nonce = uuid::Uuid::new_v4().simple();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.{nonce}.tmp"));
    horon_agent_platform::fs::write_owner_only(&tmp, contents.as_bytes())?;
    horon_agent_platform::fs::atomic_replace(&tmp, path)?;
    Ok(())
}

/// Approximate token truncation (4 chars per token) preserving valid UTF-8 boundaries.
pub fn truncate_to_token_budget(text: &str, token_limit: usize) -> String {
    let char_limit = token_limit.saturating_mul(4);
    if char_limit == 0 {
        return String::new();
    }
    if let Some((byte_idx, _)) = text.char_indices().nth(char_limit) {
        return format!("{}\n... [truncated to ~{token_limit} token budget]", &text[..byte_idx]);
    }
    text.to_string()
}

/// Current UTC timestamp formatted as RFC 3339 seconds (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

/// Current UTC date formatted as `YYYY-MM-DD`.
pub fn today_ymd() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!("{:04}-{:02}-{:02}", now.year(), u8::from(now.month()), now.day())
}

/// Current Unix epoch seconds.
pub fn now_unix_secs() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}
