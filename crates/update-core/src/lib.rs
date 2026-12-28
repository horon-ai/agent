use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

const DOWNLOAD_PROGRESS_BAR_WIDTH: usize = 24;

/// Summary emitted when `git pull` cannot reconcile the local and upstream
/// histories on its own (diverged branches, non-fast-forward, unrelated
/// histories). Callers use this to recognize a divergence and offer a merge
/// affordance instead of a generic failure.
pub const GIT_PULL_DIVERGED_SUMMARY: &str = "Local and upstream have diverged, so the update could not fast-forward.";

#[derive(Debug, Clone, Copy)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(rename = "name")]
    pub _name: Option<String>,
    #[serde(rename = "html_url")]
    pub _html_url: String,
    #[serde(rename = "published_at")]
    pub _published_at: Option<String>,
    pub assets: Vec<GitHubAsset>,
    #[serde(default)]
    #[serde(rename = "target_commitish")]
    pub _target_commitish: String,
}

/// One entry of GitHub's release list. A token that may push sees drafts too.
#[derive(Debug, Clone, Deserialize)]
pub struct ListedRelease {
    #[serde(default)]
    pub draft: bool,
    #[serde(flatten)]
    pub release: GitHubRelease,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    /// API asset URL (`.../releases/assets/<id>`); private repositories only serve assets here.
    #[serde(rename = "url", default)]
    pub api_url: String,
    #[serde(rename = "size")]
    pub _size: u64,
}

pub enum UpdateCheckResult {
    NoUpdate,
    UpdateAvailable { current: String, latest: String },
    UpdateInstalled { version: String, path: PathBuf },
    Error(String),
}

pub fn format_duration_estimate(duration: Duration) -> String {
    match duration.as_secs() {
        0..=15 => "under 15s".to_string(),
        16..=45 => "~30s".to_string(),
        46..=90 => "~1 min".to_string(),
        91..=180 => "~2-3 min".to_string(),
        181..=360 => "~3-6 min".to_string(),
        _ => "5+ min".to_string(),
    }
}

pub fn get_asset_name() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "horon-agent-linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "horon-agent-linux-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "horon-agent-macos-x86_64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "horon-agent-macos-aarch64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "horon-agent-windows-x86_64.exe"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "horon-agent-windows-aarch64.exe"
    }
    #[cfg(all(target_os = "freebsd", target_arch = "x86_64"))]
    {
        "horon-agent-freebsd-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "freebsd", target_arch = "x86_64"),
    )))]
    {
        "horon-agent-unknown"
    }
}

pub fn summarize_git_pull_failure(stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let text = stderr.trim();
    if text.is_empty() {
        return "git pull failed".to_string();
    }

    if git_pull_failure_is_divergence(text) {
        return GIT_PULL_DIVERGED_SUMMARY.to_string();
    }

    if text.contains("There is no tracking information for the current branch") {
        return "git pull failed: current branch has no upstream tracking branch".to_string();
    }

    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("hint:"))
        .unwrap_or("git pull failed");
    let line = line.strip_prefix("fatal: ").unwrap_or(line);
    if line.eq_ignore_ascii_case("git pull failed") {
        "git pull failed".to_string()
    } else {
        format!("git pull failed: {}", line)
    }
}

/// Whether `git pull` stderr indicates the local and upstream branches have
/// diverged (and therefore need a manual merge/rebase, not a fast-forward).
pub fn git_pull_failure_is_divergence(stderr: &str) -> bool {
    stderr.contains("Need to specify how to reconcile divergent branches")
        || stderr.contains("Not possible to fast-forward")
        || stderr.contains("refusing to merge unrelated histories")
        || stderr.contains("have diverged")
}

/// Whether a `summarize_git_pull_failure` summary describes a divergence.
pub fn summary_is_divergence(summary: &str) -> bool {
    summary == GIT_PULL_DIVERGED_SUMMARY
}

/// Longest single-line update summary we hand to the UI.
const UPDATE_ERROR_SUMMARY_MAX_CHARS: usize = 72;

/// Condense any update-path error into a single short line fit for a status
/// notice or a one-line card.
///
/// Update errors reach the UI from many layers (reqwest, git, cargo, tar,
/// checksum verification), so raw text is often multi-line, prefixed with
/// redundant "Update failed:" wrappers, and long enough to wrap several times.
/// Users only need to know what went wrong in a few words; the full text stays
/// in the log.
pub fn summarize_update_error(error: &str) -> String {
    let text = error.trim();
    // Divergence is matched verbatim by callers that offer a merge affordance,
    // so never rewrite it.
    if summary_is_divergence(text) || git_pull_failure_is_divergence(text) {
        return GIT_PULL_DIVERGED_SUMMARY.to_string();
    }

    // Strip the wrapper prefixes callers stack on top of each other.
    let mut stripped = text;
    while let Some(next) = ["Update failed:", "Update check failed:", "Check failed:"]
        .iter()
        .find_map(|prefix| stripped.strip_prefix(prefix))
        .map(str::trim_start)
    {
        stripped = next;
    }

    let first_line = stripped
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("unknown error");
    if summary_is_divergence(first_line) {
        return GIT_PULL_DIVERGED_SUMMARY.to_string();
    }
    if let Some(known) = known_update_error_summary(first_line) {
        return known.to_string();
    }

    // Keep one clause: drop any trailing context sentence and punctuation.
    let clause = first_line
        .split_once(". ")
        .map(|(head, _)| head)
        .unwrap_or(first_line)
        .trim_end_matches(['.', ':'])
        .trim();
    let clause = if clause.is_empty() { first_line } else { clause };

    if clause.chars().count() <= UPDATE_ERROR_SUMMARY_MAX_CHARS {
        return clause.to_string();
    }
    let truncated: String = clause.chars().take(UPDATE_ERROR_SUMMARY_MAX_CHARS - 1).collect();
    format!("{}…", truncated.trim_end())
}

/// Map noisy transport/tooling failures onto short human phrases.
fn known_update_error_summary(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(needle);

    if has("dns") || has("failed to lookup address") || has("name or service not known") {
        return Some("no network connection");
    }
    if has("timed out") || has("timeout") {
        return Some("GitHub timed out");
    }
    if has("connection refused") || has("connection reset") || has("network is unreachable") || has("tcp connect error")
    {
        return Some("could not reach GitHub");
    }
    if has("certificate") || has("tls ") || has("ssl") {
        return Some("TLS error reaching GitHub");
    }
    if has("checksum") {
        return Some("download failed checksum verification");
    }
    if has("permission denied") || has("read-only file system") || has("os error 13") {
        return Some("no permission to install the update");
    }
    if has("no space left") {
        return Some("not enough disk space");
    }
    if has("cargo build failed") {
        return Some("cargo build failed");
    }
    if has("no asset found for platform") {
        return Some("no release build for this platform");
    }
    if has("private repository needs") {
        return Some("no releases visible; set GH_TOKEN or run `gh auth login`");
    }
    if has("no releases found") {
        return Some("no releases published yet");
    }
    None
}

pub fn parse_sha256sums(contents: &str) -> Result<HashMap<String, String>> {
    let mut checksums = HashMap::new();
    for (line_idx, line) in contents.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let mut parts = line.split_whitespace();
        let Some(checksum) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            anyhow::bail!("Invalid SHA256SUMS line {}: missing filename", line_idx + 1);
        };
        if parts.next().is_some() {
            anyhow::bail!(
                "Invalid SHA256SUMS line {}: expected '<sha256>  <filename>'",
                line_idx + 1
            );
        }
        if checksum.len() != 64 || !checksum.chars().all(|c| c.is_ascii_hexdigit()) {
            anyhow::bail!("Invalid SHA256SUMS line {}: invalid SHA256 digest", line_idx + 1);
        }

        let name = name.trim_start_matches('*').to_string();
        let previous = checksums.insert(name.clone(), checksum.to_ascii_lowercase());
        if previous.is_some() {
            anyhow::bail!("Invalid SHA256SUMS line {}: duplicate entry for {}", line_idx + 1, name);
        }
    }
    Ok(checksums)
}

pub fn verify_asset_checksum_text(contents: &str, asset_name: &str, bytes: &[u8]) -> Result<()> {
    let checksums = parse_sha256sums(contents)?;
    let expected = checksums
        .get(asset_name)
        .ok_or_else(|| anyhow::anyhow!("SHA256SUMS does not list {}", asset_name))?;
    let actual = format!("{:x}", Sha256::digest(bytes));
    if !actual.eq_ignore_ascii_case(expected) {
        anyhow::bail!(
            "Checksum mismatch for {}: expected {}, got {}",
            asset_name,
            expected,
            actual
        );
    }
    Ok(())
}

/// Whether `release` follows `current` in semver order: a prerelease comes
/// before its final release, and `+build` metadata does not count.
pub fn version_is_newer(release: &str, current: &str) -> bool {
    let (release_core, release_pre) = split_version(release);
    let (current_core, current_pre) = split_version(current);
    let prerelease_order = || match (release_pre, current_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(release), Some(current)) => compare_prerelease(release, current),
    };
    release_core.cmp(&current_core).then_with(prerelease_order) == Ordering::Greater
}

/// Whether `version` names a prerelease such as `v0.2.0-beta`.
pub fn is_prerelease(version: &str) -> bool {
    split_version(version).1.is_some()
}

/// The newest published prerelease of the version that `current` is a
/// prerelease of, if it is newer than `current`.
///
/// GitHub's "latest release" is never a prerelease, so whoever runs a beta
/// would not hear of the next one.
pub fn next_prerelease(listed: Vec<ListedRelease>, current: &str) -> Option<GitHubRelease> {
    let (core, Some(_)) = split_version(current) else {
        return None;
    };
    listed
        .into_iter()
        .filter(|entry| !entry.draft && split_version(&entry.release.tag_name).0 == core)
        .map(|entry| entry.release)
        .filter(|release| version_is_newer(&release.tag_name, current))
        .reduce(|newest, release| {
            if version_is_newer(&release.tag_name, &newest.tag_name) {
                release
            } else {
                newest
            }
        })
}

/// `[v]MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]` as its numbers and prerelease.
fn split_version(version: &str) -> ((u32, u32, u32), Option<&str>) {
    let version = version.trim().trim_start_matches('v');
    let version = version.split_once('+').map_or(version, |(version, _)| version);
    let (core, prerelease) = match version.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (version, None),
    };
    let mut parts = core.split('.').map(|part| part.parse().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    ((next(), next(), next()), prerelease)
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut left = left.split('.');
    let mut right = right.split('.');
    loop {
        let order = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(left), Some(right)) => match (left.parse::<u64>(), right.parse::<u64>()) {
                (Ok(left), Ok(right)) => left.cmp(&right),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => left.cmp(right),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

pub fn format_download_progress_bar(progress: DownloadProgress) -> String {
    let human_downloaded = format_bytes(progress.downloaded);
    let Some(total) = progress.total.filter(|total| *total > 0) else {
        return format!("Downloading update... {} downloaded", human_downloaded);
    };

    let ratio = (progress.downloaded as f64 / total as f64).clamp(0.0, 1.0);
    let filled = (ratio * DOWNLOAD_PROGRESS_BAR_WIDTH as f64).round() as usize;
    let filled = filled.min(DOWNLOAD_PROGRESS_BAR_WIDTH);
    let empty = DOWNLOAD_PROGRESS_BAR_WIDTH.saturating_sub(filled);
    let percent = (ratio * 100.0).round() as u64;
    format!(
        "Downloading update... [{}{}] {:>3}% ({}/{})",
        "█".repeat(filled),
        "░".repeat(empty),
        percent,
        human_downloaded,
        format_bytes(total)
    )
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let bytes_f = bytes as f64;
    if bytes_f >= GIB {
        format!("{:.1} GiB", bytes_f / GIB)
    } else if bytes_f >= MIB {
        format!("{:.1} MiB", bytes_f / MIB)
    } else if bytes_f >= KIB {
        format!("{:.1} KiB", bytes_f / KIB)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_verification_rejects_mismatch() {
        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  horon-agent-linux-x86_64\n";
        let err = verify_asset_checksum_text(sums, "horon-agent-linux-x86_64", b"hello")
            .unwrap_err()
            .to_string();
        assert!(err.contains("Checksum mismatch"));
    }

    #[test]
    fn a_prerelease_updates_to_later_prereleases_and_its_final_release() {
        let ascending = [
            "v0.1.36",
            "v0.2.0-alpha",
            "v0.2.0-alpha.1",
            "v0.2.0-beta",
            "v0.2.0-beta.2",
            "v0.2.0-beta.11",
            "v0.2.0-rc.1",
            "v0.2.0",
            "v0.2.1",
        ];
        for (older_index, older) in ascending.iter().enumerate() {
            for (newer_index, newer) in ascending.iter().enumerate() {
                assert_eq!(
                    version_is_newer(newer, older.trim_start_matches('v')),
                    newer_index > older_index,
                    "{older} -> {newer}"
                );
            }
        }
        assert!(!version_is_newer("v0.2.0+build.2", "0.2.0"));
    }

    #[test]
    fn a_beta_is_followed_by_the_next_one_of_its_version() {
        let listed = |tags: &[(&str, bool)]| -> Vec<ListedRelease> {
            tags.iter()
                .map(|(tag, draft)| ListedRelease {
                    draft: *draft,
                    release: GitHubRelease {
                        tag_name: tag.to_string(),
                        _name: None,
                        _html_url: String::new(),
                        _published_at: None,
                        assets: Vec::new(),
                        _target_commitish: String::new(),
                    },
                })
                .collect()
        };
        let next = |tags: &[(&str, bool)], current| next_prerelease(listed(tags), current).map(|found| found.tag_name);

        let published = [
            ("v0.3.0-beta", false),
            ("v0.2.0-beta.3", true),
            ("v0.2.0-beta.1", false),
            ("v0.2.0-beta.2", false),
            ("v0.2.0-beta", false),
            ("v0.1.36", false),
        ];
        assert_eq!(next(&published, "0.2.0-beta").as_deref(), Some("v0.2.0-beta.2"));
        assert_eq!(next(&published, "v0.2.0-beta.2"), None);
        assert_eq!(next(&published, "0.1.36"), None);
    }
}
