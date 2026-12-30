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
    let prev_install = std::env::var_os("HORON_AGENT_INSTALL_DIR");
    horon_agent_core::env::set_var("HORON_AGENT_INSTALL_DIR", temp_home.path().join("bin"));
    let prev_home = std::env::var_os("HORON_HOME");
    horon_agent_core::env::set_var("HORON_HOME", temp_home.path());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    if let Some(previous) = prev_install {
        horon_agent_core::env::set_var("HORON_AGENT_INSTALL_DIR", previous);
    } else {
        horon_agent_core::env::remove_var("HORON_AGENT_INSTALL_DIR");
    }
    if let Some(prev_home) = prev_home {
        horon_agent_core::env::set_var("HORON_HOME", prev_home);
    } else {
        horon_agent_core::env::remove_var("HORON_HOME");
    }
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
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
fn updating_launchers_keeps_links_to_a_different_installation() {
    with_temp_horon_agent_home(|| {
        install_release_pair("1.0.0", b"local agent", b"local client");
        update_current_symlink("1.0.0").unwrap();
        let other = tempfile::tempdir().unwrap();
        let bin = launcher_dir().unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let alias = launcher_alias_paths().unwrap().remove(0);
        let client = launcher_tui_path().unwrap();
        for (path, name) in [(&alias, binary_name().to_owned()), (&client, tui_binary_name())] {
            let source = other.path().join(name);
            std::fs::write(&source, b"other installation").unwrap();
            platform_support::atomic_symlink_swap(&source, path, &bin.join("staged")).unwrap();
        }
        update_launcher_symlink_to_current().unwrap();
        assert_eq!(std::fs::read(alias).unwrap(), b"other installation");
        assert_eq!(std::fs::read(client).unwrap(), b"other installation");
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
