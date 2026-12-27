use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod build_inputs;
use build_inputs::{BuildSemver, parse_metadata, parse_semver};

// Build metadata generator for the horon-agent workspace.
//
// This is the single source of truth for the HORON_AGENT_* compile-time values that
// previously lived in the root `horon-agent` crate's build.rs. It is hosted in the
// leaf `horon-agent-build-meta` crate so every workspace crate can read identical
// values (via `horon_agent_build_meta::*`) without duplicating this script.
//
// NOTE: because this crate's own package version is unrelated to horon-agent's, we
// parse the root `Cargo.toml` `[package].version` for the base semver instead
// of `CARGO_PKG_VERSION`.

fn main() {
    let repo_root = repo_root();
    let metadata_path = std::env::var_os("HORON_AGENT_BUILD_METADATA_FILE");
    let metadata = load_metadata(metadata_path.as_deref().map(Path::new));

    let pkg_version = root_package_version(&repo_root).unwrap_or_else(|| "0.0.0".to_string());
    let base_version = parse_semver(&pkg_version).unwrap_or(BuildSemver {
        major: 0,
        minor: 0,
        patch: 0,
        prerelease: None,
    });
    let explicit_semver = parse_semver_from_env();
    let has_explicit_semver = explicit_semver.is_some();
    let build_semver = resolve_build_semver(&repo_root, &base_version, explicit_semver);
    let full_semver = build_semver.full();
    let base_semver = base_version.full();
    let update_semver = if has_explicit_semver {
        full_semver.clone()
    } else {
        base_semver.clone()
    };

    // Get recent commit messages with commit timestamps and version tag decorations.
    // When `changelog_raw` is not supplied externally, one `git log -700` call also
    // carries HEAD's `%h` short hash and `%ci` commit date on its first line,
    // avoiding two extra `git` subprocess spawns on dev builds.
    let (changelog, log_head_hash, log_head_date) =
        if let Some(raw_log) = env_or_metadata(&metadata, "HORON_AGENT_BUILD_CHANGELOG_RAW", "changelog_raw") {
            (format_changelog(&raw_log, false), None, None)
        } else if let Some(raw_log) = git_output(&repo_root, ["log", "-700", "--format=%h|%ci|%ct|%D|%s"]) {
            let (head_hash, head_date) = raw_log
                .lines()
                .next()
                .and_then(|first| {
                    let mut parts = first.splitn(3, '|');
                    let hash = parts.next()?.trim();
                    let date = parts.next()?.trim();
                    Some((
                        (!hash.is_empty()).then(|| hash.to_string()),
                        (!date.is_empty()).then(|| date.to_string()),
                    ))
                })
                .unwrap_or((None, None));
            (format_changelog(&raw_log, true), head_hash, head_date)
        } else {
            (String::new(), None, None)
        };

    let git_hash = env_or_metadata(&metadata, "HORON_AGENT_BUILD_GIT_HASH", "git_hash")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or(log_head_hash)
        .or_else(|| {
            git_output(&repo_root, ["rev-parse", "--short", "HEAD"])
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());

    // Get git commit date (full datetime with timezone for accurate age calculation)
    let git_date = env_or_metadata(&metadata, "HORON_AGENT_BUILD_GIT_DATE", "git_date")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or(log_head_date)
        .or_else(|| {
            git_output(&repo_root, ["log", "-1", "--format=%ci"])
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());

    let dirty = match std::env::var("HORON_AGENT_BUILD_GIT_DIRTY") {
        Ok(value) => is_truthy_dirty(&value),
        Err(_) => metadata
            .get("git_dirty")
            .map(|value| is_truthy_dirty(value))
            .or_else(|| git_output(&repo_root, ["status", "--porcelain"]).map(|output| !output.is_empty()))
            .unwrap_or(false),
    };

    // Get git tag (e.g., "v0.1.2" if HEAD is tagged, or "v0.1.2-3-gabc1234" if ahead)
    let git_tag = env_or_metadata(&metadata, "HORON_AGENT_BUILD_GIT_TAG", "git_tag")
        .or_else(|| git_output(&repo_root, ["describe", "--tags", "--always"]))
        .map(|value| value.trim().to_string())
        .unwrap_or_default();

    // Build version string:
    //   Release:    v0.2.17 (abc1234)
    //   Prerelease: v0.2.0-alpha.1 (abc1234)
    //   Dev:        v0.2.17-dev (abc1234)
    //   Dirty:      v0.2.17-dev (abc1234, dirty)
    let is_release = std::env::var("HORON_AGENT_RELEASE_BUILD").is_ok();
    let version = if is_release {
        format!("v{full_semver} ({git_hash})")
    } else if build_semver.prerelease.is_some() {
        // The suffix already names the stage, so `-dev` would invent a version
        // no tag names (`v0.2.0-alpha-dev`); a dirty tree stays visible.
        if dirty {
            format!("v{full_semver} ({git_hash}, dirty)")
        } else {
            format!("v{full_semver} ({git_hash})")
        }
    } else if dirty {
        format!("v{full_semver}-dev ({git_hash}, dirty)")
    } else {
        format!("v{full_semver}-dev ({git_hash})")
    };

    // Set environment variables for compilation
    println!("cargo:rustc-env=HORON_AGENT_GIT_HASH={}", git_hash);
    println!("cargo:rustc-env=HORON_AGENT_GIT_DATE={}", git_date);
    println!("cargo:rustc-env=HORON_AGENT_VERSION={}", version);
    println!("cargo:rustc-env=HORON_AGENT_SEMVER={}", full_semver);
    println!("cargo:rustc-env=HORON_AGENT_BASE_SEMVER={}", base_semver);
    println!("cargo:rustc-env=HORON_AGENT_UPDATE_SEMVER={}", update_semver);
    println!("cargo:rustc-env=HORON_AGENT_GIT_TAG={}", git_tag);
    println!("cargo:rustc-env=HORON_AGENT_CHANGELOG={}", changelog);
    println!("cargo:rustc-env=HORON_AGENT_PKG_VERSION={}", pkg_version);

    // Profile and feature list, so an A/B run can refuse to compare a debug
    // binary against a release one (or two feature sets) instead of attributing
    // a build difference to the code under test. Only the profile is readable
    // here: this build script belongs to the leaf `build-meta` crate, whose own
    // feature set is empty, so `CARGO_FEATURE_*` here says nothing about the
    // crate actually being measured. Each crate reports its own feature list
    // from its own `cfg!` flags.
    let build_profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=HORON_AGENT_BUILD_PROFILE={}", build_profile);

    // Forward HORON_AGENT_RELEASE_BUILD env var if set (CI sets this for release binaries)
    if is_release {
        println!("cargo:rustc-env=HORON_AGENT_RELEASE_BUILD=1");
        // An installer writes the file anew, so its date says nothing about the
        // build. A development build keeps using it: its file is as old as its
        // last link, while this script reruns on few of them.
        if let Some(seconds) = build_unix_time() {
            println!("cargo:rustc-env=HORON_AGENT_BUILD_UNIX_TIME={seconds}");
        }
    }
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    // Re-run only on inputs that should genuinely change the embedded metadata.
    //
    // IMPORTANT: we deliberately do NOT declare `.git/HEAD` or `.git/index` as
    // `rerun-if-changed` inputs. Those files' mtimes change on every `git add`,
    // `git status`, commit, and concurrent-agent git op. Cargo treats a build
    // script as dirty whenever any declared input is newer than the script's
    // output file, reruns it, and then force-recompiles every dependent crate
    // via StaleDepFingerprint -- even when the emitted output is byte-identical.
    // Since `horon-agent-build-meta` sits at the bottom of the crate graph
    // (base -> app-core -> tui -> cli all depend on it), watching the git files
    // turned routine git activity into a full-tree recompile (~18s) on every
    // incremental build. See the deterministic-semver note in
    // `resolve_build_semver` for the companion fix.
    //
    // Correctness is preserved where it matters:
    //   * Release/dist builds set HORON_AGENT_RELEASE_BUILD=1 and HORON_AGENT_BUILD_SEMVER,
    //     both of which DO force a rerun (declared below), so released binaries
    //     always embed the exact version/hash.
    //   * A `[package].version` bump touches Cargo.toml (declared below), which
    //     refreshes the embedded metadata for the next build.
    //   * `cargo clean` / editing this build script naturally re-runs it.
    // For ordinary dev builds the embedded git hash/dirty flag may lag the very
    // latest commit within a session; that is a cosmetic `--version` detail and
    // an acceptable trade for keeping incremental builds incremental.
    println!("cargo:rerun-if-changed={}", repo_root.join("Cargo.toml").display());
    println!("cargo:rerun-if-env-changed=HORON_AGENT_RELEASE_BUILD");
    println!("cargo:rerun-if-env-changed=HORON_AGENT_BUILD_SEMVER");
    // Allow callers to force a metadata refresh (e.g. install scripts) without a
    // full clean, by bumping this env var.
    println!("cargo:rerun-if-env-changed=HORON_AGENT_BUILD_GIT_HASH");
    println!("cargo:rerun-if-env-changed=HORON_AGENT_BUILD_GIT_DATE");
    println!("cargo:rerun-if-env-changed=HORON_AGENT_BUILD_GIT_DIRTY");
    println!("cargo:rerun-if-env-changed=HORON_AGENT_BUILD_GIT_TAG");
    for directive in build_inputs::metadata_rerun_inputs(metadata_path.as_deref()) {
        println!("{directive}");
    }
}

/// Seconds since the epoch, or the date a reproducible build asks for.
fn build_unix_time() -> Option<u64> {
    if let Ok(given) = std::env::var("SOURCE_DATE_EPOCH") {
        if let Ok(seconds) = given.trim().parse() {
            return Some(seconds);
        }
        println!("cargo:warning=SOURCE_DATE_EPOCH={given} is not a number of seconds");
    }
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => Some(elapsed.as_secs()),
        Err(_) => None,
    }
}

/// Workspace root, derived from this crate's manifest dir (`crates/build-meta`).
fn repo_root() -> PathBuf {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    // crates/build-meta -> crates -> <repo root>
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .unwrap_or(manifest_dir)
}

/// Parse `[package].version` from the root `Cargo.toml` without a toml dep.
fn root_package_version(repo_root: &Path) -> Option<String> {
    let data = fs::read_to_string(repo_root.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in data.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package && let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let value = rest.trim().trim_matches('"').to_string();
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }
    None
}

/// The `HORON_AGENT_BUILD_SEMVER` override CI passes as the release tag.
///
/// Parsed rather than copied so a suffix is kept and a malformed value is not
/// embedded in the binary; the pruning is deliberate, because a bad override
/// must not silently rename a release.
fn parse_semver_from_env() -> Option<BuildSemver> {
    std::env::var("HORON_AGENT_BUILD_SEMVER")
        .ok()
        .and_then(|value| parse_semver(&value))
}

fn resolve_build_semver(repo_root: &Path, base_version: &BuildSemver, explicit: Option<BuildSemver>) -> BuildSemver {
    if let Some(explicit) = explicit {
        return explicit;
    }

    // Dev builds derive the patch number deterministically from committed git
    // state: `base.patch + <commits since the base-version tag>`. This is a pure
    // function of HEAD, so the emitted HORON_AGENT_SEMVER/HORON_AGENT_VERSION only change when
    // an actual commit lands, NOT on every build-script rerun.
    let offset =
        commits_since_base_tag(repo_root, (base_version.major, base_version.minor, base_version.patch)).unwrap_or(0);
    BuildSemver {
        major: base_version.major,
        minor: base_version.minor,
        patch: base_version.patch.saturating_add(offset),
        prerelease: base_version.prerelease.clone(),
    }
}

/// Count commits between the base-version tag (`vMAJOR.MINOR.PATCH`) and HEAD.
/// Returns `None` when git is unavailable or the tag does not exist yet, in which
/// case the caller falls back to the base patch (still deterministic).
fn commits_since_base_tag(repo_root: &Path, base_version: (u32, u32, u32)) -> Option<u32> {
    let tag = format!("v{}.{}.{}", base_version.0, base_version.1, base_version.2);
    let range = format!("{tag}..HEAD");
    let out = git_output(repo_root, ["rev-list", "--count", range.as_str()])?;
    out.trim().parse::<u32>().ok()
}

fn is_truthy_dirty(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed == "1"
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
        || trimmed.eq_ignore_ascii_case("dirty")
}

/// Normalize to `"hash<RS>tag<RS>timestamp<RS>subject"` using ASCII record/unit
/// separators so fields can safely contain punctuation.
fn format_changelog(raw_log: &str, includes_iso_date: bool) -> String {
    raw_log
        .lines()
        .filter_map(|line| {
            let (hash, timestamp, decorations, subject) = if includes_iso_date {
                let mut parts = line.splitn(5, '|');
                let hash = parts.next()?;
                let _iso_date = parts.next()?;
                (
                    hash,
                    parts.next().unwrap_or(""),
                    parts.next().unwrap_or(""),
                    parts.next()?,
                )
            } else {
                let mut parts = line.splitn(4, '|');
                (
                    parts.next()?,
                    parts.next().unwrap_or(""),
                    parts.next().unwrap_or(""),
                    parts.next()?,
                )
            };
            let tag = decorations
                .split(',')
                .map(str::trim)
                .find(|d| d.starts_with("tag: v"))
                .and_then(|d| d.strip_prefix("tag: "))
                .unwrap_or("");
            Some(format!("{hash}\x1e{tag}\x1e{timestamp}\x1e{subject}"))
        })
        .collect::<Vec<_>>()
        .join("\x1f")
}

fn load_metadata(path: Option<&Path>) -> HashMap<String, String> {
    let Some(path) = path else {
        return HashMap::new();
    };
    match fs::read_to_string(path) {
        Ok(data) => parse_metadata(&data),
        Err(_) => HashMap::new(),
    }
}

fn env_or_metadata(metadata: &HashMap<String, String>, env_name: &str, metadata_key: &str) -> Option<String> {
    match std::env::var(env_name) {
        Ok(value) => Some(value),
        Err(_) => metadata.get(metadata_key).cloned(),
    }
}

fn git_output<const N: usize>(repo_root: &Path, args: [&str; N]) -> Option<String> {
    let output = Command::new("git").current_dir(repo_root).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}
