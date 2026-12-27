use super::*;
/// `pair_device` persists the registry to `HORON_HOME`, so a test that pairs
/// must hold the shared test-env lock and point the process at a private home;
/// otherwise it races the gateway control tests and rewrites the real user home.
struct IsolatedHome {
    previous: Option<std::ffi::OsString>,
    _dir: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            previous,
            _dir: dir,
            _lock: lock,
        }
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match &self.previous {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

#[test]
fn test_device_registry_token_auth() {
    let _home = IsolatedHome::new();
    let mut registry = DeviceRegistry::default();

    // Pair a device
    let token = registry.pair_device("test-device-1".to_string(), "Test iPhone".to_string(), None);

    // Validate correct token
    assert!(registry.validate_token(&token).is_some());
    let device = registry.validate_token(&token).unwrap();
    assert_eq!(device.name, "Test iPhone");
    assert_eq!(device.id, "test-device-1");

    // Validate wrong token
    assert!(registry.validate_token("wrong-token").is_none());

    // Token hash should be stored, not raw token
    assert!(registry.devices[0].token_hash.starts_with("sha256:"));
}

#[test]
fn test_authorize_ws_device_rejects_unknown_and_revoked_with_401() {
    let _home = IsolatedHome::new();
    let mut registry = DeviceRegistry::default();
    let token = registry.pair_device("dev-1".to_string(), "iPhone".to_string(), None);

    // Unknown token -> 401 at handshake time.
    let unknown = "a".repeat(64);
    let err = auth::authorize_ws_device(&registry, &unknown).expect_err("unknown token must be rejected");
    assert_eq!(err.status(), 401);
    assert!(
        err.body().as_deref().unwrap_or_default().contains("re-pair"),
        "401 body should tell the client to re-pair"
    );

    // Revoked device -> same 401 path.
    registry.devices.retain(|d| d.id != "dev-1");
    let err = auth::authorize_ws_device(&registry, &token).expect_err("revoked token must be rejected");
    assert_eq!(err.status(), 401);
}

#[test]
fn a_pairing_code_ends_after_too_many_wrong_ones() {
    let _home = IsolatedHome::new();
    let mut registry = DeviceRegistry::default();
    let wrong = |code: &str| if code == "000000" { "000001" } else { "000000" };

    let code = registry.generate_pairing_code();
    for _ in 0..9 {
        assert!(!registry.validate_code(wrong(&code)));
    }
    // Every guess is on disk, because each request reads the registry again.
    registry = DeviceRegistry::load();
    assert!(registry.validate_code(&code), "a few typing mistakes are fine");

    let code = registry.generate_pairing_code();
    for _ in 0..10 {
        assert!(!registry.validate_code(wrong(&code)));
    }
    registry = DeviceRegistry::load();
    assert!(!registry.validate_code(&code));
}
