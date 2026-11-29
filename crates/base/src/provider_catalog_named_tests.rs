use super::*;

/// The runtime-slot variables `apply_named_provider_profile_env` sets for a
/// no-auth `[providers.<name>]` profile, saved and restored around a test.
struct NamedProfileEnv {
    vars: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _home: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

const SLOT_VARS: [&str; 6] = [
    "HORON_HOME",
    "HORON_AGENT_NAMED_PROVIDER_PROFILE",
    "HORON_AGENT_OPENROUTER_ALLOW_NO_AUTH",
    "HORON_AGENT_OPENROUTER_CACHE_NAMESPACE",
    "HORON_AGENT_OPENROUTER_API_KEY_NAME",
    "DEEPSEEK_API_KEY",
];

impl NamedProfileEnv {
    /// A no-auth named profile `gateway` is the active runtime, and no
    /// built-in preset has a credential anywhere.
    fn no_auth_gateway() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("tempdir");
        let vars = SLOT_VARS.iter().map(|key| (*key, std::env::var_os(key))).collect();
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::set_var("HORON_AGENT_NAMED_PROVIDER_PROFILE", "gateway");
        crate::env::set_var("HORON_AGENT_OPENROUTER_ALLOW_NO_AUTH", "1");
        crate::env::set_var("HORON_AGENT_OPENROUTER_CACHE_NAMESPACE", "gateway");
        crate::env::remove_var("HORON_AGENT_OPENROUTER_API_KEY_NAME");
        crate::env::remove_var("DEEPSEEK_API_KEY");
        Self {
            vars,
            _home: home,
            _lock: lock,
        }
    }
}

impl Drop for NamedProfileEnv {
    fn drop(&mut self) {
        for (key, value) in &self.vars {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
    }
}

#[test]
fn a_no_auth_named_profile_does_not_configure_builtin_presets() {
    let _env = NamedProfileEnv::no_auth_gateway();
    let deepseek = openai_compatible_profile_by_id("deepseek").expect("DeepSeek preset");

    assert!(
        !openai_compatible_profile_is_configured(deepseek),
        "a preset with no key must stay unconfigured while a no-auth named profile is active"
    );
}

#[test]
fn a_builtin_preset_with_its_own_key_stays_configured_beside_a_named_profile() {
    let _env = NamedProfileEnv::no_auth_gateway();
    crate::env::set_var("DEEPSEEK_API_KEY", "sk-test-deepseek");
    let deepseek = openai_compatible_profile_by_id("deepseek").expect("DeepSeek preset");

    assert!(openai_compatible_profile_is_configured(deepseek));
}

#[test]
fn a_no_auth_named_profile_still_counts_as_configured_auth() {
    let _env = NamedProfileEnv::no_auth_gateway();
    crate::auth::AuthStatus::invalidate_cache();

    assert_eq!(
        crate::auth::AuthStatus::check().openai_compatible_any,
        crate::auth::AuthState::Available
    );
    crate::auth::AuthStatus::invalidate_cache();
}
