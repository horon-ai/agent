use super::*;
use crate::config::ApprovalMode;

fn table(text: &str) -> Table {
    text.parse().expect("the test's TOML")
}

/// The configuration a user with `user` in the file gets under `managed`.
fn under(managed: &str, user: &str) -> Config {
    let managed = table(managed);
    check(&managed).expect("the managed settings apply");
    let user = Value::Table(table(user)).try_into().expect("the user's settings");
    apply(&user, &managed).expect("both together apply")
}

#[test]
fn a_managed_value_wins_and_the_rest_stays_the_users() {
    let config = under(
        r#"
        [tools]
        approval_mode = "write"
        disabled = ["browser"]
        [sandbox]
        enabled = true
        [[tools.bash_patterns]]
        pattern = "git push*"
        approval = "deny"
        "#,
        r#"
        [tools]
        approval_mode = "yolo"
        disabled = []
        ask_policy = "error"
        [sandbox]
        enabled = false
        network = false
        [display]
        language = "ko"
        "#,
    );
    assert_eq!(config.tools.approval_mode, ApprovalMode::Write);
    assert_eq!(config.tools.disabled, ["browser"]);
    assert_eq!(config.tools.bash_patterns.len(), 1);
    assert!(config.sandbox.enabled);
    assert!(!config.sandbox.network, "the user's own restriction");
    assert_eq!(config.tools.ask_policy, crate::config::AskPolicy::Error);
    assert_eq!(config.language_setting().as_str(), "ko");
}

#[test]
fn a_managed_provider_is_added_beside_the_users() {
    let config = under(
        r#"
        [provider]
        default_provider = "company"
        [providers.company]
        type = "openai-compatible"
        base_url = "https://llm.example.com/v1"
        default_model = "house"
        [[providers.company.models]]
        id = "house"
        context_window = 200000
        "#,
        r#"
        [provider]
        default_provider = "mine"
        [providers.mine]
        base_url = "http://127.0.0.1:1/v1"
        "#,
    );
    assert_eq!(config.provider.default_provider.as_deref(), Some("company"));
    assert!(config.providers.contains_key("mine"));
    assert_eq!(
        config.providers["company"].base_url, "https://llm.example.com/v1",
        "the managed profile"
    );
}

#[test]
fn a_setting_that_would_do_nothing_is_an_error() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("managed.toml");
    for (text, named) in [
        // In a user's file this one means `all`.
        ("[tools]\napproval_mode = \"wirte\"", "tools.approval_mode"),
        ("[tools]\nprofile = \"corre\"", "tools.profile"),
        ("[tools]\naproval_mode = \"write\"", "tools.aproval_mode"),
        ("[sandbox]\nenabled = \"yes\"", "line 2"),
        ("language = \"ko\"", "[display]"),
        ("[providers.demo]\napi_key = \"private-fixture\n", "line 2"),
    ] {
        std::fs::write(&path, text).expect("the file");
        let error = read(&path).expect_err(text);
        assert!(!format!("{error:#}").contains("private-fixture"));
        assert!(format!("{error:#}").contains(named), "{text}: {error:#}");
    }
}

#[test]
fn a_value_may_be_written_in_every_way_a_users_file_allows() {
    for text in [
        "[tools]\ndisabled = []\napproval_mode = \"yolo\"\napproval_grant_ttl_days = 1",
        "[compaction]\nrelevance_keep_threshold = 0.7",
        // Another spelling of a known value.
        "[display]\nlanguage = \"ja\"",
        "[providers.company]\nbase_url = \"https://llm.example.com/v1\"\ntype = \"openai_responses\"",
    ] {
        check(&table(text)).expect(text);
    }
}

#[test]
fn only_a_missing_file_means_no_policy() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("managed.toml");
    assert!(read(&path).expect("no file is fine").is_none());
    std::fs::write(&path, "[tools\n").expect("the file");
    let error = read(&path).expect_err("a broken file is not");
    assert!(format!("{error:#}").contains("managed.toml"), "{error:#}");
    std::fs::write(&path, "[tools]\napproval_mode = \"all\"\n").expect("the file");
    let table = read(&path).expect("it applies").expect("it is there");
    assert!(find(&table, "tools.approval_mode").is_some());
    assert!(find(&table, "tools.profile").is_none());
}
