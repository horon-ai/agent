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
