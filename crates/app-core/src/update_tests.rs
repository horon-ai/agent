use super::*;
#[test]
fn activate_prepared_version_rolls_back_launcher_aliases_on_failure() {
    let _guard = crate::storage::lock_test_env();
    let prev_home = std::env::var_os("HORON_HOME");
    let prev_install = std::env::var_os("HORON_AGENT_INSTALL_DIR");
    let temp = tempfile::tempdir().expect("temp home");
    horon_agent_base::env::set_var("HORON_HOME", temp.path());
    horon_agent_base::env::remove_var("HORON_AGENT_INSTALL_DIR");

    let v1_bin = build::version_binary_path("1.0.0").unwrap();
    fs::create_dir_all(v1_bin.parent().unwrap()).unwrap();
    fs::write(&v1_bin, b"agent-v1").unwrap();
    fs::write(build::version_tui_path("1.0.0").unwrap(), b"tui-v1").unwrap();
    activate_prepared_version("1.0.0", "v1.0.0", "https://example.invalid/v1").unwrap();

    let v2_bin = build::version_binary_path("2.0.0").unwrap();
    fs::create_dir_all(v2_bin.parent().unwrap()).unwrap();
    fs::write(&v2_bin, b"agent-v2").unwrap();
    fs::write(build::version_tui_path("2.0.0").unwrap(), b"tui-v2").unwrap();

    // Point update_metadata.json through a symlink to valid JSON: load succeeds,
    // all channel and launcher swaps succeed, then save() refuses the symlink
    // and triggers rollback after the aliases were moved to v2.
    let meta_path = temp.path().join("update_metadata.json");
    let meta_target = temp.path().join("metadata-target.json");
    fs::rename(&meta_path, &meta_target).unwrap();
    if horon_agent_platform::fs::symlink_file(&meta_target, &meta_path).is_err() {
        match prev_home {
            Some(value) => horon_agent_base::env::set_var("HORON_HOME", value),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        match prev_install {
            Some(value) => horon_agent_base::env::set_var("HORON_AGENT_INSTALL_DIR", value),
            None => horon_agent_base::env::remove_var("HORON_AGENT_INSTALL_DIR"),
        }
        return;
    }

    // Also remove one alias before the failing activation so rollback must
    // remove newly created aliases as well as restoring existing ones.
    let aliases = horon_agent_build_support::launcher_alias_paths().unwrap();
    fs::remove_file(&aliases[0]).unwrap();

    let result = activate_prepared_version("2.0.0", "v2.0.0", "https://example.invalid/v2");

    let launcher_bytes = fs::read(build::launcher_binary_path().unwrap()).unwrap();
    let launcher_tui_bytes = fs::read(build::launcher_tui_path().unwrap()).unwrap();
    let current_tui_bytes = fs::read(build::current_tui_path().unwrap()).unwrap();
    let first_alias_exists = aliases[0].symlink_metadata().is_ok();
    let remaining_alias_bytes: Vec<Vec<u8>> = aliases[1..].iter().map(|alias| fs::read(alias).unwrap()).collect();

    match prev_home {
        Some(value) => horon_agent_base::env::set_var("HORON_HOME", value),
        None => horon_agent_base::env::remove_var("HORON_HOME"),
    }
    match prev_install {
        Some(value) => horon_agent_base::env::set_var("HORON_AGENT_INSTALL_DIR", value),
        None => horon_agent_base::env::remove_var("HORON_AGENT_INSTALL_DIR"),
    }

    assert!(result.is_err(), "symlinked metadata path must trigger rollback");
    assert_eq!(launcher_bytes, b"agent-v1");
    assert_eq!(
        launcher_tui_bytes, b"tui-v1",
        "the horon-tui launcher must roll back alongside horon-agent"
    );
    assert_eq!(current_tui_bytes, b"tui-v1");
    assert!(
        !first_alias_exists,
        "an alias created during a failed activation must be removed on rollback"
    );
    for bytes in remaining_alias_bytes {
        assert_eq!(
            bytes, b"agent-v1",
            "launcher alias must roll back alongside horon-agent"
        );
    }
}
