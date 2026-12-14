use super::Config;

struct HomeEnvGuard(Option<std::ffi::OsString>);

impl HomeEnvGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", path);
        Config::invalidate_cache();
        Self(prev)
    }
}

impl Drop for HomeEnvGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(prev) => crate::env::set_var("HORON_HOME", prev),
            None => crate::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

#[test]
fn check_strict_rejects_unknown_keys_and_missing_default_provider() {
    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::TempDir::new().expect("tempdir");
    let _home = HomeEnvGuard::set(dir.path());

    let path = Config::path().expect("config path");
    std::fs::write(&path, "[features]\nauto_pokke = true\n").expect("write typo key");
    let err = Config::check_strict().expect_err("unknown [features] key must fail check_strict");
    assert!(err.to_string().contains("features.auto_pokke"), "{err}");

    std::fs::write(&path, "[provider]\ndefault_provider = \"nonexistent\"\n").expect("write missing default_provider");
    let err = Config::check_strict().expect_err("missing default_provider must fail check_strict");
    assert!(err.to_string().contains("default_provider"), "{err}");

    std::fs::write(
        &path,
        "[providers.mock]\ntype = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:8080/v1\"\nbogus = 1\n",
    )
    .expect("write typo provider key");
    let err = Config::check_strict().expect_err("unknown [providers.mock] key must fail check_strict");
    assert!(err.to_string().contains("providers.mock.bogus"), "{err}");

    std::fs::write(
        &path,
        "[features]\nauto_poke = false\n\n[hosting]\nallow_shared_children = false\n\n[harness_api]\ninsecure_behind_proxy = false\n\n[desktop.voice]\nkept = true\n\n[provider]\ndefault_provider = \"mock\"\n\n[providers.mock]\ntype = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:8080/v1\"\nauth = \"none\"\ndefault_model = \"mock-model\"\nmodels = [{ id = \"mock-model\" }]\n\n[providers.mock.roles]\naux = \"mock-model\"\n",
    )
    .expect("write valid config");
    let valid = Config::check_strict().expect("valid config with hosting/harness_api/desktop/roles must pass");
    assert_eq!(valid.provider.default_provider.as_deref(), Some("mock"));
}

#[test]
fn language_config_parses_aliases_validates_strict_and_persists_canonical_values() {
    use super::{Language, LanguageSetting};

    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::TempDir::new().expect("tempdir");
    let _home = HomeEnvGuard::set(dir.path());
    let prev_lang = std::env::var_os("HORON_AGENT_LANGUAGE");
    crate::env::remove_var("HORON_AGENT_LANGUAGE");
    Config::invalidate_cache();

    let path = Config::path().expect("config path");

    // Default with no language configured is `auto`, resolving to OS locale.
    std::fs::write(&path, "").expect("write empty config");
    Config::invalidate_cache();
    let default_cfg = Config::check_strict().expect("empty config passes strict check");
    assert_eq!(default_cfg.language_setting(), LanguageSetting::Auto);
    assert_eq!(default_cfg.effective_language_with(Language::Ko), Language::Ko);
    assert_eq!(default_cfg.effective_language_with(Language::En), Language::En);

    // `[display] language = "ja"` normalizes to `jp` and overrides OS detection.
    std::fs::write(&path, "[display]\nlanguage = \"ja\"\n").expect("write ja alias");
    Config::invalidate_cache();
    let jp_cfg = Config::check_strict().expect("ja alias must pass strict check");
    assert_eq!(jp_cfg.language_setting(), LanguageSetting::Explicit(Language::Jp));
    assert_eq!(jp_cfg.effective_language_with(Language::Ko), Language::Jp);

    // Top-level `language = "cn"` normalizes to `zh`.
    std::fs::write(&path, "language = \"cn\"\n").expect("write top-level cn alias");
    Config::invalidate_cache();
    let zh_cfg = Config::check_strict().expect("top-level cn alias must pass strict check");
    assert_eq!(zh_cfg.language_setting(), LanguageSetting::Explicit(Language::Zh));

    // Explicit `auto` resets to device detection.
    std::fs::write(&path, "[display]\nlanguage = \"auto\"\n").expect("write auto");
    Config::invalidate_cache();
    let auto_cfg = Config::check_strict().expect("auto must pass strict check");
    assert_eq!(auto_cfg.language_setting(), LanguageSetting::Auto);

    // Unsupported code is rejected strictly.
    std::fs::write(&path, "[display]\nlanguage = \"fr\"\n").expect("write unsupported fr");
    Config::invalidate_cache();
    let err = Config::check_strict().expect_err("unsupported language must fail strict check");
    assert!(err.to_string().contains("unsupported language"), "{err}");

    // Persisting canonical values writes `[display] language = "jp"` then `"auto"`.
    std::fs::write(&path, "").expect("reset config");
    Config::set_language(Language::Jp).expect("persist jp");
    let raw_jp = std::fs::read_to_string(&path).expect("read config after jp");
    assert!(raw_jp.contains("language = \"jp\""), "{raw_jp}");
    assert_eq!(
        Config::check_strict().expect("re-parse jp").language_setting(),
        LanguageSetting::Explicit(Language::Jp)
    );

    Config::set_language_setting(LanguageSetting::Auto).expect("persist auto");
    let raw_auto = std::fs::read_to_string(&path).expect("read config after auto");
    assert!(raw_auto.contains("language = \"auto\""), "{raw_auto}");
    assert_eq!(
        Config::check_strict().expect("re-parse auto").language_setting(),
        LanguageSetting::Auto
    );

    // Base static prompt defaults to English without exceeding the 3,983-byte cap.
    let base_prompt = include_str!("../prompt/system_prompt.md");
    assert!(base_prompt.contains("in English by default"));
    assert!(!base_prompt.contains("in the user's language"));
    assert!(
        base_prompt.len() <= 3983,
        "base prompt grew to {} bytes",
        base_prompt.len()
    );

    match prev_lang {
        Some(prev) => crate::env::set_var("HORON_AGENT_LANGUAGE", prev),
        None => crate::env::remove_var("HORON_AGENT_LANGUAGE"),
    }
    Config::invalidate_cache();
}
