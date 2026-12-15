use super::*;
use std::path::PathBuf;

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().expect("temp directory");
    let config = dir.path().join("config.json");
    let launcher = dir.path().join("Horon command with spaces");
    fs::write(&launcher, b"fixture").expect("create launcher fixture");
    (dir, config, launcher)
}

#[test]
fn appends_one_argv_provider_without_changing_existing_values() {
    let (dir, config, launcher) = fixture();
    let input = json!({
        "version": 1,
        "pluginsEnabled": false,
        "daemon": {"relay": {"enabled": false}, "listen": "127.0.0.1:6767"},
        "agents": {"providers": {"custom": {"command": ["unchanged"], "enabled": false}}}
    });
    fs::write(&config, input.to_string()).expect("test config");
    assert_eq!(
        register_existing(dir.path(), &launcher).expect("registration"),
        Registration::Added
    );
    let first = fs::read(&config).expect("updated config");
    let mut parsed: Value = serde_json::from_slice(&first).expect("valid config");
    let entry = parsed["agents"]["providers"]
        .as_object_mut()
        .expect("provider object")
        .remove("horon")
        .expect("entry");
    assert_eq!(
        entry,
        json!({"extends":"acp","label":"Horon","command":[launcher.to_str().expect("valid path"),"acp"]})
    );
    assert_eq!(parsed, input);
    assert_eq!(
        register_existing(dir.path(), &launcher).expect("repeat"),
        Registration::Preserved
    );
    assert_eq!(fs::read(&config).expect("same bytes"), first);
}

#[test]
fn missing_malformed_and_custom_config_stay_untouched() {
    let (dir, config, launcher) = fixture();
    assert_eq!(
        register_existing(dir.path(), &launcher).expect("missing config"),
        Registration::Skipped
    );
    assert!(!config.exists());
    for text in [
        "{broken",
        "[]",
        r#"{"agents":null}"#,
        r#"{"agents":{"providers":{"horon":{"enabled":false}}}}"#,
    ] {
        fs::write(&config, text).expect("test config");
        assert_eq!(
            register_existing(dir.path(), &launcher).expect("no writes"),
            Registration::Preserved
        );
        assert_eq!(fs::read_to_string(&config).expect("unchanged"), text);
    }
}

#[test]
fn refuses_to_overwrite_an_observed_concurrent_edit() {
    let (dir, config, _) = fixture();
    fs::write(&config, b"{}").expect("initial config");
    let stat = fs::metadata(&config).expect("original metadata");
    fs::write(&config, b"{\"version\":1}").expect("outside writer");
    assert_eq!(
        publish_if_unchanged(dir.path(), &config, &stat, b"{}", b"{\"candidate\":true}").expect("conflict"),
        Registration::Preserved
    );
    assert_eq!(fs::read(&config).expect("outside config"), b"{\"version\":1}");
}

#[cfg(unix)]
#[test]
fn refuses_config_symlinks_and_keeps_restrictive_mode() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (dir, config, launcher) = fixture();
    let payload = dir.path().join("other.json");
    fs::write(&payload, b"{}").expect("symlink target");
    symlink(&payload, &config).expect("symlink");
    assert_eq!(
        register_existing(dir.path(), &launcher).expect("no writes"),
        Registration::Skipped
    );
    assert_eq!(fs::read(&payload).expect("unchanged"), b"{}");
    fs::remove_file(&config).expect("remove test symlink");
    fs::write(&config, b"{}").expect("test config");
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("restrict test config");
    assert_eq!(
        register_existing(dir.path(), &launcher).expect("write"),
        Registration::Added
    );
    assert_eq!(
        fs::metadata(&config).expect("updated config").permissions().mode() & 0o777,
        0o600
    );
}
