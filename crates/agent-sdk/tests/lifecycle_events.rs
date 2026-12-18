//! Lifecycle and all-session event behavior which cannot be exercised by the
//! protocol-only socket-pair tests.

#![cfg(unix)]

use horon_agent_sdk::inherit_credentials;
use std::path::PathBuf;
#[test]
fn rotating_credentials_are_shared_but_mutable_config_is_copied() {
    let sandbox = tempfile::tempdir().expect("sandbox");
    let user = sandbox.path().join("user");
    let instance = sandbox.path().join("instance");
    std::fs::create_dir(&user).expect("user home");
    std::fs::write(user.join("auth.json"), r#"{"refresh":"v1"}"#).expect("auth");
    std::fs::write(user.join("config.toml"), "[auth]\n").expect("config");
    std::fs::write(user.join("auth-refresh-state.json"), "stale").expect("derived state");

    let inherited = inherit_credentials(&user, &instance).expect("inherit credentials");
    assert!(inherited.contains(&PathBuf::from("auth.json")));
    assert!(
        std::fs::symlink_metadata(instance.join("auth.json"))
            .expect("auth metadata")
            .file_type()
            .is_symlink()
    );
    assert!(
        !std::fs::symlink_metadata(instance.join("config.toml"))
            .expect("config metadata")
            .file_type()
            .is_symlink()
    );
    assert!(!instance.join("auth-refresh-state.json").exists());

    std::fs::write(user.join("auth.json"), r#"{"refresh":"v2"}"#).expect("rotate");
    assert_eq!(
        std::fs::read_to_string(instance.join("auth.json")).expect("shared auth"),
        r#"{"refresh":"v2"}"#
    );
}
