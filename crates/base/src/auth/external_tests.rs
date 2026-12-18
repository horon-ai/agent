use super::*;
use tempfile::TempDir;

fn write_auth_file(path: &std::path::Path, value: serde_json::Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_string(&value).unwrap()).unwrap();
}

#[test]
fn opencode_api_key_imports_from_trusted_file() {
    let _guard = crate::storage::lock_test_env();
    let dir = TempDir::new().unwrap();
    let prev = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", dir.path());

    let path = ExternalAuthSource::OpenCode.path().unwrap();
    write_auth_file(
        &path,
        serde_json::json!({
            "opencode": { "type": "api", "key": "oc_test_secret" }
        }),
    );

    assert!(load_api_key_for_env("OPENCODE_API_KEY").is_none());
    trust_external_auth_source(ExternalAuthSource::OpenCode).unwrap();
    assert_eq!(
        load_api_key_for_env("OPENCODE_API_KEY").as_deref(),
        Some("oc_test_secret")
    );

    if let Some(prev) = prev {
        crate::env::set_var("HORON_HOME", prev);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}

#[test]
fn pi_shell_command_api_keys_are_not_executed() {
    let _guard = crate::storage::lock_test_env();
    let dir = TempDir::new().unwrap();
    let prev = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", dir.path());

    let path = ExternalAuthSource::Pi.path().unwrap();
    write_auth_file(
        &path,
        serde_json::json!({
            "openai": { "type": "api_key", "key": "!security find-generic-password -ws openai" }
        }),
    );

    trust_external_auth_source(ExternalAuthSource::Pi).unwrap();
    assert!(load_api_key_for_env("OPENAI_API_KEY").is_none());

    if let Some(prev) = prev {
        crate::env::set_var("HORON_HOME", prev);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}
