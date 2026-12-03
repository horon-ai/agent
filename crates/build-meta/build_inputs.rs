use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;

/// A release tag as `MAJOR.MINOR.PATCH` plus an optional prerelease suffix.
///
/// The suffix is kept because a release build of `v0.2.0-alpha.1` must report
/// exactly that: the release workflow, the archive installer and the Windows
/// installer all compare `--version` against the tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemver {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub prerelease: Option<String>,
}

impl BuildSemver {
    /// `MAJOR.MINOR.PATCH`, with `-PRERELEASE` when the tag carries one.
    pub fn full(&self) -> String {
        match &self.prerelease {
            Some(prerelease) => format!("{}.{}.{}-{}", self.major, self.minor, self.patch, prerelease),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

/// Parse `[v]MAJOR.MINOR.PATCH[-PRERELEASE]`; build metadata is refused.
pub fn parse_semver(value: &str) -> Option<BuildSemver> {
    let trimmed = value.trim().trim_start_matches('v');
    let (core, prerelease) = match trimmed.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (trimmed, None),
    };
    // `+build` has no release identity of its own, so it is not a version here.
    if core.contains('+') || prerelease.is_some_and(|pre| pre.is_empty() || pre.contains('+')) {
        return None;
    }
    if let Some(prerelease) = prerelease
        && !prerelease
            .split('.')
            .all(|identifier| !identifier.is_empty() && identifier.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    {
        return None;
    }
    let mut parts = core.split('.');
    let Ok(major) = parts.next()?.parse() else {
        return None;
    };
    let Ok(minor) = parts.next()?.parse() else {
        return None;
    };
    let Ok(patch) = parts.next()?.parse() else {
        return None;
    };
    if parts.next().is_some() {
        return None;
    }
    Some(BuildSemver {
        major,
        minor,
        patch,
        prerelease: prerelease.map(str::to_string),
    })
}

/// Parse `HORON_AGENT_BUILD_METADATA_FILE` contents once into a key-value map.
pub fn parse_metadata(data: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut lines = data.lines();
    while let Some(line) = lines.next() {
        if let Some((entry_key, marker)) = line.split_once("<<") {
            let mut value = String::new();
            for value_line in lines.by_ref() {
                if value_line == marker {
                    break;
                }
                if !value.is_empty() {
                    value.push('\n');
                }
                value.push_str(value_line);
            }
            map.entry(entry_key.to_string()).or_insert(value);
            continue;
        }
        if let Some((entry_key, entry_value)) = line.split_once('=') {
            map.entry(entry_key.to_string())
                .or_insert_with(|| entry_value.to_string());
        }
    }
    map
}

/// Snapshot contents are build inputs even when no Git checkout is available.
pub fn metadata_rerun_inputs(path: Option<&OsStr>) -> Vec<String> {
    let mut inputs = vec![
        "cargo:rerun-if-env-changed=HORON_AGENT_BUILD_METADATA_FILE".to_owned(),
        "cargo:rerun-if-env-changed=HORON_AGENT_BUILD_CHANGELOG_RAW".to_owned(),
        "cargo:rerun-if-changed=build_inputs.rs".to_owned(),
    ];
    if let Some(path) = path {
        inputs.push(format!("cargo:rerun-if-changed={}", Path::new(path).display()));
    }
    inputs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_snapshot_still_tracks_metadata_environment() {
        let inputs = metadata_rerun_inputs(None);
        assert!(inputs.contains(&"cargo:rerun-if-env-changed=HORON_AGENT_BUILD_METADATA_FILE".into()));
        assert!(inputs.contains(&"cargo:rerun-if-env-changed=HORON_AGENT_BUILD_CHANGELOG_RAW".into()));
        assert_eq!(inputs.len(), 3);
    }

    #[test]
    fn snapshot_contents_are_tracked_without_git() {
        let inputs = metadata_rerun_inputs(Some(OsStr::new(".horon-agent-release-metadata/build.txt")));
        assert!(inputs.contains(&"cargo:rerun-if-changed=.horon-agent-release-metadata/build.txt".into()));
        assert_eq!(inputs.len(), 4);
    }

    #[test]
    fn snapshot_metadata_parses_heredocs_and_scalars_in_one_pass() {
        let raw = "git_hash=abc1234\nchangelog_raw<<EOF\nabc1234|1700000000||feat: a=b\ndef5678|1699999900|tag: v0.2.0|fix: c\nEOF\ngit_dirty=false\n";
        let parsed = parse_metadata(raw);
        assert_eq!(parsed.get("git_hash").map(String::as_str), Some("abc1234"));
        assert_eq!(parsed.get("git_dirty").map(String::as_str), Some("false"));
        assert_eq!(
            parsed.get("changelog_raw").map(String::as_str),
            Some("abc1234|1700000000||feat: a=b\ndef5678|1699999900|tag: v0.2.0|fix: c")
        );
        assert!(!parsed.contains_key("abc1234|1700000000||feat: a"));
    }
}
