use super::*;

fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static ENV_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    ENV_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_temp_horon_agent_home<T>(f: impl FnOnce() -> T) -> T {
    let _guard = test_env_lock();
    let temp_home = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("HORON_HOME");
    horon_agent_core::env::set_var("HORON_HOME", temp_home.path());
    let result = f();
    if let Some(prev_home) = prev_home {
        horon_agent_core::env::set_var("HORON_HOME", prev_home);
    } else {
        horon_agent_core::env::remove_var("HORON_HOME");
    }
    result
}

fn create_git_repo_fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(temp.path().join(".git")).expect("create .git dir");
    std::fs::write(
        temp.path().join("Cargo.toml"),
        "[package]\nname = \"horon-agent\"\nversion = \"0.0.0\"\n",
    )
    .expect("write Cargo.toml");
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(temp.path())
        .output()
        .expect("git init");
    std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(temp.path())
        .output()
        .expect("git config email");
    std::process::Command::new("git")
        .args(["config", "user.name", "Test User"])
        .current_dir(temp.path())
        .output()
        .expect("git config name");
    std::process::Command::new("git")
        .args(["add", "Cargo.toml"])
        .current_dir(temp.path())
        .output()
        .expect("git add");
    std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(temp.path())
        .output()
        .expect("git commit");
    temp
}

#[cfg(unix)]
#[test]
fn test_smoke_test_server_protocol_uses_fresh_connection_after_ping() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("smoke.sock");
    let listener = UnixListener::bind(&socket_path).expect("bind unix listener");

    let server = std::thread::spawn(move || {
        let (first, _) = listener.accept().expect("accept ping client");
        let mut first = BufReader::new(first);
        let mut line = String::new();
        first.read_line(&mut line).expect("read ping request");
        assert!(line.contains("\"type\":\"ping\""));
        first
            .get_mut()
            .write_all(b"{\"type\":\"pong\",\"id\":1}\n")
            .expect("write pong");

        let (second, _) = listener.accept().expect("accept subscribe client");
        let mut second = BufReader::new(second);
        line.clear();
        second.read_line(&mut line).expect("read subscribe request");
        assert!(line.contains("\"type\":\"subscribe\""));
        second
            .get_mut()
            .write_all(b"{\"type\":\"ack\",\"id\":2}\n")
            .expect("write subscribe ack");
    });

    smoke_test_server_protocol(&socket_path, "/tmp").expect("smoke test protocol succeeds");
    server.join().expect("server thread join");
}

#[test]
fn test_find_repo_in_ancestors_walks_upward() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("horon-agent-repo");
    let nested = repo.join("a").join("b").join("c");

    std::fs::create_dir_all(repo.join(".git")).expect("create .git");
    std::fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"horon-agent\"\nversion = \"0.0.0\"\n",
    )
    .expect("write Cargo.toml");
    std::fs::create_dir_all(&nested).expect("create nested dirs");

    let found = find_repo_in_ancestors(&nested).expect("repo should be found");
    assert_eq!(found, repo);
}

#[test]
fn launcher_dir_uses_sandbox_bin_when_horon_agent_home_is_set() {
    with_temp_horon_agent_home(|| {
        let launcher_dir = launcher_dir().expect("launcher dir");
        let expected = storage::horon_agent_dir().expect("horon-agent dir").join("bin");
        assert_eq!(launcher_dir, expected);
    });
}

#[test]
fn update_launcher_symlink_stays_inside_sandbox_home() {
    with_temp_horon_agent_home(|| {
        let version = "sandbox-current";
        let version_binary = install_binary_at_version(std::env::current_exe().as_ref().unwrap(), version)
            .expect("install test version");
        update_current_symlink(version).expect("update current symlink");

        let launcher = update_launcher_symlink_to_current().expect("update launcher");
        let expected_launcher = storage::horon_agent_dir()
            .expect("horon-agent dir")
            .join("bin")
            .join(binary_name());
        assert_eq!(launcher, expected_launcher);
        assert_eq!(
            std::fs::canonicalize(&launcher).expect("canonical launcher"),
            std::fs::canonicalize(version_binary).expect("canonical version binary")
        );
    });
}

#[test]
fn dirty_source_state_uses_fingerprint_in_version_label() {
    let repo = create_git_repo_fixture();
    std::fs::write(repo.path().join("notes.txt"), "dirty change\n").expect("write dirty file");

    let state = current_source_state(repo.path()).expect("source state");
    assert!(state.dirty);
    assert!(state.version_label.starts_with(&format!("{}-dirty-", state.short_hash)));
    assert!(state.version_label.len() > state.short_hash.len() + 7);
}

#[test]
fn explicit_promotion_pins_installed_version_without_moving_client_channels() {
    with_temp_horon_agent_home(|| {
        let stable = "0.22.0";
        let current = "abc1234-dirty-deadbeef";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), stable).expect("install stable");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), current).expect("install current");
        update_stable_symlink(stable).expect("publish stable");
        update_current_symlink(current).expect("publish current");
        update_shared_server_symlink(stable).expect("shared server initially tracks stable");

        let previous = promote_version_to_shared_server(current).expect("promote current");

        assert_eq!(previous.as_deref(), Some(stable));
        assert_eq!(read_shared_server_version().unwrap().as_deref(), Some(current));
        assert_eq!(read_current_version().unwrap().as_deref(), Some(current));
        assert_eq!(read_stable_version().unwrap().as_deref(), Some(stable));
        assert!(!shared_server_tracks_stable().expect("explicit promotion should pin the channel"));

        let previous = promote_version_to_shared_server(current).expect("repeat promotion");
        assert_eq!(
            previous.as_deref(),
            Some(current),
            "repeating the same promotion is idempotent"
        );
    });
}

#[test]
fn explicit_promotion_rejects_missing_and_path_like_versions() {
    with_temp_horon_agent_home(|| {
        let missing = promote_version_to_shared_server("not-installed").expect_err("missing version must be rejected");
        assert!(missing.to_string().contains("Version binary not found"));

        for invalid in ["", "..", "../stable", r"..\stable", "C:\\stable"] {
            let error = promote_version_to_shared_server(invalid).expect_err("path-like version must be rejected");
            assert!(
                error.to_string().contains("Invalid installed version label"),
                "unexpected error for {invalid:?}: {error:#}"
            );
        }
    });
}

#[test]
fn shared_server_candidate_prefers_approved_channel_over_current() {
    with_temp_horon_agent_home(|| {
        let approved_version = "shared-ok";
        let current_version = "current-dev";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), approved_version)
            .expect("install approved version");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), current_version)
            .expect("install current version");
        update_shared_server_symlink(approved_version).expect("update shared server");
        // The shared-server channel counts as current enough while it tracks the
        // stable marker; that is what lets it outrank the newer `current` build.
        update_stable_symlink(approved_version).expect("update stable");
        update_current_symlink(current_version).expect("update current");

        let candidate = shared_server_update_candidate().expect("expected shared-server candidate");
        assert_eq!(candidate.1, "shared-server");
        let selected = std::fs::canonicalize(candidate.0).expect("canonical selected");
        let approved =
            std::fs::canonicalize(version_binary_path(approved_version).unwrap()).expect("canonical approved");
        assert_eq!(selected, approved);
    });
}

#[test]
fn normal_shared_server_candidate_repairs_stale_shared_channel_to_stable() {
    with_temp_horon_agent_home(|| {
        let stale_version = "0.14.2";
        let installed_version = "0.17.0";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), stale_version)
            .expect("install stale shared version");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), installed_version)
            .expect("install installed version");
        update_shared_server_symlink(stale_version).expect("update shared server");
        update_stable_symlink(installed_version).expect("update stable");
        update_current_symlink(installed_version).expect("update current");

        let candidate = shared_server_update_candidate().expect("expected stable shared-server candidate");
        assert_eq!(candidate.1, "stable");
        let selected = std::fs::canonicalize(candidate.0).expect("canonical selected");
        let installed =
            std::fs::canonicalize(version_binary_path(installed_version).unwrap()).expect("canonical installed");
        assert_eq!(selected, installed);
    });
}

#[test]
fn normal_shared_server_candidate_allows_shared_channel_matching_stable() {
    with_temp_horon_agent_home(|| {
        let installed_version = "0.17.0";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), installed_version)
            .expect("install installed version");
        update_shared_server_symlink(installed_version).expect("update shared server");
        update_stable_symlink(installed_version).expect("update stable");

        let candidate = shared_server_update_candidate().expect("expected matching shared-server candidate");
        assert_eq!(candidate.1, "shared-server");
    });
}

#[test]
fn normal_shared_server_candidate_ignores_shared_channel_with_missing_marker() {
    with_temp_horon_agent_home(|| {
        let shared_version = "0.14.2";
        let installed_version = "0.17.0";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), shared_version)
            .expect("install shared version");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), installed_version)
            .expect("install installed version");
        update_shared_server_symlink(shared_version).expect("update shared server");
        std::fs::remove_file(shared_server_version_file().unwrap()).expect("remove marker");
        update_stable_symlink(installed_version).expect("update stable");

        let candidate =
            shared_server_update_candidate().expect("expected stable candidate when shared marker is missing");
        assert_eq!(candidate.1, "stable");
    });
}

#[test]
fn normal_shared_server_candidate_ignores_shared_channel_with_corrupt_marker() {
    with_temp_horon_agent_home(|| {
        let shared_version = "0.14.2";
        let installed_version = "0.17.0";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), shared_version)
            .expect("install shared version");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), installed_version)
            .expect("install installed version");
        update_shared_server_symlink(shared_version).expect("update shared server");
        std::fs::write(shared_server_version_file().unwrap(), "not-the-installed-version")
            .expect("write corrupt marker");
        update_stable_symlink(installed_version).expect("update stable");

        let candidate =
            shared_server_update_candidate().expect("expected stable candidate when shared marker is corrupt");
        assert_eq!(candidate.1, "stable");
    });
}

#[test]
fn version_match_detects_installed_channel_by_semver_or_git_hash() {
    with_temp_horon_agent_home(|| {
        std::fs::create_dir_all(builds_dir().unwrap()).expect("create builds dir");
        std::fs::write(stable_version_file().unwrap(), "0.17.0").expect("write stable marker");
        assert!(version_matches_installed_channel("v0.17.0 (abc1234)", "different"));
        assert!(!version_matches_installed_channel("v0.14.2", "different"));

        std::fs::write(stable_version_file().unwrap(), "abc1234-dirty-build").expect("write git marker");
        assert!(version_matches_installed_channel("v0.14.2-dev (abc1234)", "abc1234"));
    });
}

#[test]
fn shared_server_tracks_stable_when_marker_missing() {
    with_temp_horon_agent_home(|| {
        std::fs::create_dir_all(builds_dir().unwrap()).expect("create builds dir");
        // No shared-server marker at all: nothing deliberate to protect.
        assert!(shared_server_tracks_stable().expect("tracks stable"));
    });
}

#[test]
fn shared_server_tracks_stable_when_equal_to_stable() {
    with_temp_horon_agent_home(|| {
        std::fs::create_dir_all(builds_dir().unwrap()).expect("create builds dir");
        std::fs::write(stable_version_file().unwrap(), "0.17.0").expect("write stable");
        std::fs::write(shared_server_version_file().unwrap(), "0.17.0").expect("write shared");
        assert!(shared_server_tracks_stable().expect("tracks stable"));
    });
}

#[test]
fn shared_server_does_not_track_stable_when_pinned_to_selfdev() {
    with_temp_horon_agent_home(|| {
        std::fs::create_dir_all(builds_dir().unwrap()).expect("create builds dir");
        std::fs::write(stable_version_file().unwrap(), "0.17.0").expect("write stable");
        std::fs::write(shared_server_version_file().unwrap(), "56f43c3d-dirty-deadbeef").expect("write shared");
        assert!(!shared_server_tracks_stable().expect("does not track stable"));
    });
}

#[test]
fn advance_shared_server_carries_forward_when_tracking_stable() {
    with_temp_horon_agent_home(|| {
        let old = "0.17.0";
        let new = "0.18.0";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), old).expect("install old");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), new).expect("install new");
        update_stable_symlink(old).expect("stable old");
        update_shared_server_symlink(old).expect("shared old");

        let advanced = advance_shared_server_if_tracking_stable(new).expect("advance");
        assert!(advanced);
        assert_eq!(
            read_shared_server_version().unwrap().as_deref(),
            Some(new),
            "shared-server should follow the update"
        );
    });
}

#[test]
fn advance_shared_server_preserves_pinned_selfdev_build() {
    with_temp_horon_agent_home(|| {
        let stable_old = "0.17.0";
        let selfdev = "56f43c3d-dirty-deadbeef";
        let update = "0.18.0";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), stable_old).expect("install stable");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), selfdev).expect("install selfdev");
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), update).expect("install update");
        update_stable_symlink(stable_old).expect("stable");
        update_shared_server_symlink(selfdev).expect("shared selfdev");

        let advanced = advance_shared_server_if_tracking_stable(update).expect("advance");
        assert!(!advanced, "must not advance a deliberately-promoted build");
        assert_eq!(
            read_shared_server_version().unwrap().as_deref(),
            Some(selfdev),
            "self-dev shared-server build must be preserved across update"
        );
    });
}

/// Simulate the channel mutations performed by `/update`'s stable install path
/// (`download_and_install_blocking_with_progress`), without doing any network
/// I/O. This is the exact sequence: advance shared-server if tracking stable,
/// then move stable/current/launcher to the freshly installed version.
fn simulate_stable_update_channel_swap(new_version: &str) {
    install_binary_at_version(std::env::current_exe().as_ref().unwrap(), new_version).expect("install update version");
    // /update tries to carry the daemon's reload target forward, but only when
    // shared-server is tracking stable.
    advance_shared_server_if_tracking_stable(new_version).expect("advance shared-server");
    update_stable_symlink(new_version).expect("update stable");
    update_current_symlink(new_version).expect("update current");
    update_launcher_symlink_to_current().expect("update launcher");
}

/// Resolve the binary the long-lived daemon would actually reload into for a
/// *normal* (non-self-dev) session. This mirrors `reload_exec_target` /
/// `server_update_candidate` in the server, which both go through
/// `shared_server_update_candidate()`.
fn daemon_reload_target_version() -> Option<String> {
    let (candidate, _label) = shared_server_update_candidate()?;
    let canonical = std::fs::canonicalize(&candidate).unwrap_or(candidate);
    // versions/<version>/horon-agent -> <version>
    canonical
        .parent()
        .and_then(|p| p.file_name())
        .map(|name| name.to_string_lossy().into_owned())
}

/// Reproduces the user-reported "/update gives the new client but a stale
/// server" bug.
///
/// Repro setup matches a real self-dev machine state observed in the field:
/// the `shared-server` channel is pinned to a self-dev build that differs from
/// `stable`. When the user runs `/update`, the client channels advance to the
/// new release, but `advance_shared_server_if_tracking_stable` refuses to move
/// the pinned shared-server channel, so the daemon's reload target stays on the
/// old self-dev binary forever.
///
/// EXPECTED (post-fix): after `/update`, the daemon's reload target resolves to
/// the freshly installed release version, so a reconnecting client can upgrade
/// the server too.
#[test]
fn update_leaves_daemon_reload_target_stale_when_shared_server_pinned_to_selfdev() {
    with_temp_horon_agent_home(|| {
        // Field state: client + server both on an old self-dev build.
        let old_selfdev = "3f160da1-dirty-e756d52efca9";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), old_selfdev).expect("install old selfdev");
        // `stable` lags behind (a previously released version).
        let old_stable = "0.14.3";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), old_stable).expect("install old stable");
        update_stable_symlink(old_stable).expect("stable");
        update_current_symlink(old_selfdev).expect("current selfdev");
        update_shared_server_symlink(old_selfdev).expect("shared-server selfdev");

        // User runs `/update`: a newer release ships and the client installs it.
        let new_release = "0.15.0";
        simulate_stable_update_channel_swap(new_release);

        // Client side is upgraded: current + stable now point at the release.
        assert_eq!(
            read_current_version().unwrap().as_deref(),
            Some(new_release),
            "client `current` channel should advance on /update"
        );
        assert_eq!(
            read_stable_version().unwrap().as_deref(),
            Some(new_release),
            "client `stable` channel should advance on /update"
        );

        // Server side: what would the daemon reload into? This is the bug.
        let target = daemon_reload_target_version();
        assert_eq!(
            target.as_deref(),
            Some(new_release),
            "BUG: after /update the daemon's reload target is still stale \
             (shared-server pinned to {old_selfdev}); the user gets a new client \
             but the long-lived server never upgrades. shared-server-version={:?}",
            read_shared_server_version().unwrap()
        );
    });
}

/// Control case: when `shared-server` is tracking `stable` (the normal,
/// non-self-dev install), `/update` correctly advances the daemon's reload
/// target. This guards against a fix that over-corrects and breaks the healthy
/// path.
#[test]
fn update_advances_daemon_reload_target_when_shared_server_tracks_stable() {
    with_temp_horon_agent_home(|| {
        let old_release = "0.14.3";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), old_release).expect("install old release");
        update_stable_symlink(old_release).expect("stable");
        update_current_symlink(old_release).expect("current");
        update_shared_server_symlink(old_release).expect("shared-server tracks stable");

        let new_release = "0.15.0";
        simulate_stable_update_channel_swap(new_release);

        assert_eq!(
            daemon_reload_target_version().as_deref(),
            Some(new_release),
            "daemon reload target should advance with /update when tracking stable"
        );
    });
}

/// Write a distinct, real binary into `versions/<version>/horon-agent` with an
/// explicit mtime so channel-repair mtime comparisons are deterministic
/// (install_binary_at_version hard-links and would share an mtime).
fn write_versioned_binary(version: &str, mtime: std::time::SystemTime) -> PathBuf {
    let dir = builds_dir().unwrap().join("versions").join(version);
    std::fs::create_dir_all(&dir).expect("create version dir");
    let path = dir.join(binary_name());
    std::fs::write(&path, format!("bin {version}")).expect("write binary");
    std::fs::File::open(&path)
        .expect("open binary")
        .set_modified(mtime)
        .expect("set mtime");
    path
}

#[test]
fn repair_repoints_stale_shared_server_to_newer_stable() {
    use std::time::{Duration, SystemTime};
    with_temp_horon_agent_home(|| {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let old = "0.14.6";
        let new = "0.22.0";
        // shared-server pinned to the OLD build; stable advanced to the NEW
        // release (the "current client, no-op /update, stale server" state).
        write_versioned_binary(old, base);
        write_versioned_binary(new, base + Duration::from_secs(60));
        update_shared_server_symlink(old).expect("pin shared-server old");
        update_stable_symlink(new).expect("stable new");

        let outcome = repair_stale_shared_server_channel().expect("repair");
        assert_eq!(
            outcome,
            SharedServerRepair::Repaired {
                previous: Some(old.to_string()),
                repaired_to: new.to_string(),
            },
        );
        assert_eq!(
            read_shared_server_version().unwrap().as_deref(),
            Some(new),
            "shared-server should be dragged forward to stable"
        );
    });
}

#[test]
fn repair_is_noop_when_shared_server_already_matches_stable() {
    use std::time::{Duration, SystemTime};
    with_temp_horon_agent_home(|| {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let v = "0.22.0";
        write_versioned_binary(v, base);
        update_shared_server_symlink(v).expect("shared");
        update_stable_symlink(v).expect("stable");

        assert_eq!(
            repair_stale_shared_server_channel().expect("repair"),
            SharedServerRepair::AlreadyCurrent,
        );
        assert_eq!(read_shared_server_version().unwrap().as_deref(), Some(v));
    });
}

#[test]
fn repair_preserves_fresher_selfdev_pin() {
    use std::time::{Duration, SystemTime};
    with_temp_horon_agent_home(|| {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let stable_old = "0.14.3";
        let selfdev_new = "56f43c3d-dirty-deadbeef";
        // Deliberately-promoted self-dev build that is NEWER than stable must be
        // preserved (the whole point of pinning shared-server).
        write_versioned_binary(stable_old, base);
        write_versioned_binary(selfdev_new, base + Duration::from_secs(120));
        update_stable_symlink(stable_old).expect("stable");
        update_shared_server_symlink(selfdev_new).expect("pin newer self-dev");

        assert_eq!(
            repair_stale_shared_server_channel().expect("repair"),
            SharedServerRepair::AlreadyCurrent,
            "must not downgrade a fresher self-dev pin to an older stable"
        );
        assert_eq!(read_shared_server_version().unwrap().as_deref(), Some(selfdev_new),);
    });
}

#[test]
fn repair_preserves_older_selfdev_pin() {
    use std::time::{Duration, SystemTime};
    with_temp_horon_agent_home(|| {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let selfdev_old = "56f43c3d-dirty-deadbeef";
        let stable_new = "0.22.0";
        write_versioned_binary(selfdev_old, base);
        write_versioned_binary(stable_new, base + Duration::from_secs(120));
        update_shared_server_symlink(selfdev_old).expect("pin older self-dev");
        update_stable_symlink(stable_new).expect("stable new");

        assert_eq!(
            repair_stale_shared_server_channel().expect("repair"),
            SharedServerRepair::AlreadyCurrent,
            "repair must not overwrite a deliberately-pinned self-dev build"
        );
        assert_eq!(read_shared_server_version().unwrap().as_deref(), Some(selfdev_old),);
    });
}

#[test]
fn repair_never_downgrades_when_stable_is_older() {
    use std::time::{Duration, SystemTime};
    with_temp_horon_agent_home(|| {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let shared_new = "0.22.0";
        let stable_old = "0.14.3";
        write_versioned_binary(stable_old, base);
        write_versioned_binary(shared_new, base + Duration::from_secs(90));
        update_shared_server_symlink(shared_new).expect("shared new");
        update_stable_symlink(stable_old).expect("stable old");

        assert_eq!(
            repair_stale_shared_server_channel().expect("repair"),
            SharedServerRepair::AlreadyCurrent,
            "repair must never move shared-server backward to an older stable"
        );
        assert_eq!(read_shared_server_version().unwrap().as_deref(), Some(shared_new),);
    });
}

#[test]
fn launcher_update_installs_horon_and_hrn_aliases_for_the_same_binary() {
    with_temp_horon_agent_home(|| {
        let version = "alias-current";
        let version_binary = install_binary_at_version(std::env::current_exe().as_ref().unwrap(), version)
            .expect("install test version");
        update_current_symlink(version).expect("update current symlink");

        let launcher = update_launcher_symlink_to_current().expect("update launcher");

        let aliases = launcher_alias_paths().expect("alias paths");
        let names: Vec<_> = aliases
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
            .collect();
        let suffix = std::env::consts::EXE_SUFFIX;
        assert_eq!(names, [format!("horon{suffix}"), format!("hrn{suffix}")]);
        for alias in aliases {
            assert_eq!(alias.parent(), launcher.parent());
            assert_eq!(
                std::fs::read(&alias).expect("alias"),
                std::fs::read(&version_binary).expect("version binary")
            );
        }
    });
}

#[test]
fn launcher_update_never_replaces_an_unrelated_program_named_like_an_alias() {
    with_temp_horon_agent_home(|| {
        let version = "alias-foreign";
        install_binary_at_version(std::env::current_exe().as_ref().unwrap(), version).expect("install test version");
        update_current_symlink(version).expect("update current symlink");
        let bin = launcher_dir().expect("launcher dir");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let suffix = std::env::consts::EXE_SUFFIX;
        let foreign = bin.join(format!("horon{suffix}"));
        std::fs::write(&foreign, "#!/bin/sh\necho other\n").expect("foreign file");

        update_launcher_symlink_to_current().expect("update launcher");

        assert_eq!(
            std::fs::read_to_string(&foreign).expect("foreign intact"),
            "#!/bin/sh\necho other\n"
        );
        assert!(bin.join(format!("hrn{suffix}")).exists());
    });
}

#[test]
fn a_source_install_keeps_the_interactive_client_beside_the_agent() {
    with_temp_horon_agent_home(|| {
        let suffix = std::env::consts::EXE_SUFFIX;
        let with_client = tempfile::tempdir().expect("build dir");
        let agent = with_client.path().join(binary_name());
        std::fs::write(&agent, b"agent").expect("agent");
        std::fs::write(with_client.path().join(format!("horon-tui{suffix}")), b"client one").expect("client");

        let first = install_binary_at_version(&agent, "with-client").expect("install with client");
        let staged = first.parent().expect("version dir").join(format!("horon-tui{suffix}"));
        assert_eq!(std::fs::read(&staged).expect("staged client"), b"client one");
        update_current_symlink("with-client").expect("current");

        // A build that produced only the agent must not leave the new version
        // without a client: the active version's client comes along.
        let agent_only = tempfile::tempdir().expect("agent-only build dir");
        let lone_agent = agent_only.path().join(binary_name());
        std::fs::write(&lone_agent, b"agent two").expect("agent");
        let second = install_binary_at_version(&lone_agent, "agent-only").expect("install agent only");
        let carried = second.parent().expect("version dir").join(format!("horon-tui{suffix}"));
        assert_eq!(std::fs::read(&carried).expect("carried client"), b"client one");
    });
}

/// Install an agent and its interactive client as `version`, the way a release lands.
fn install_release_pair(version: &str, agent: &[u8], client: &[u8]) {
    let build = tempfile::tempdir().expect("build dir");
    let agent_path = build.path().join(binary_name());
    std::fs::write(&agent_path, agent).expect("agent");
    std::fs::write(build.path().join(tui_binary_name()), client).expect("client");
    install_binary_at_version(&agent_path, version).expect("install version");
}

#[test]
fn activation_moves_the_interactive_client_with_the_agent() {
    with_temp_horon_agent_home(|| {
        install_release_pair("1.0.0", b"agent one", b"client one");
        update_stable_symlink("1.0.0").expect("stable");
        update_current_symlink("1.0.0").expect("current");
        update_launcher_symlink_to_current().expect("launcher");
        assert_eq!(
            std::fs::read(launcher_tui_path().unwrap()).expect("launcher client"),
            b"client one"
        );

        install_release_pair("2.0.0", b"agent two", b"client two");
        update_stable_symlink("2.0.0").expect("stable");
        update_current_symlink("2.0.0").expect("current");
        update_launcher_symlink_to_current().expect("launcher");

        assert_eq!(
            std::fs::read(stable_tui_path().unwrap()).expect("stable client"),
            b"client two"
        );
        assert_eq!(
            std::fs::read(current_tui_path().unwrap()).expect("current client"),
            b"client two"
        );
        assert_eq!(
            std::fs::read(launcher_tui_path().unwrap()).expect("launcher client"),
            b"client two"
        );
        assert_eq!(
            std::fs::read(launcher_binary_path().unwrap()).expect("launcher"),
            b"agent two"
        );
    });
}

#[test]
fn launcher_update_never_replaces_an_unrelated_program_named_horon_tui() {
    with_temp_horon_agent_home(|| {
        install_release_pair("1.0.0", b"agent one", b"client one");
        update_current_symlink("1.0.0").expect("current");
        let foreign = launcher_tui_path().expect("launcher client path");
        std::fs::create_dir_all(foreign.parent().unwrap()).expect("bin dir");
        std::fs::write(&foreign, "#!/bin/sh\necho other\n").expect("foreign file");

        update_launcher_symlink_to_current().expect("update launcher");

        assert_eq!(
            std::fs::read_to_string(&foreign).expect("foreign intact"),
            "#!/bin/sh\necho other\n"
        );
    });
}
