use super::*;
use crate::auth::test_sandbox::AuthTestSandbox;
use crate::session::Session;
use serde_json::json;

#[test]
fn new_sessions_take_the_default_preset_and_a_launch_model_outranks_its_model() {
    let _sandbox = AuthTestSandbox::new().unwrap();
    std::fs::write(
        crate::config::Config::path().unwrap(),
        "[agents]\nmodel_preset = \"deep\"\n\n[model_presets.deep]\nmodel = \"focus\"\neffort = \"high\"\nroles = { swarm = \"daily\" }\n",
    )
    .unwrap();
    crate::config::Config::invalidate_cache();
    let profile = serde_json::from_value(json!({
        "base_url": "http://127.0.0.1:1/v1",
        "auth": "none",
        "default_model": "daily",
        "models": [{"id": "daily"}, {"id": "focus"}]
    }))
    .unwrap();
    let provider = crate::provider::external::build_named_openai_compatible_runtime("fixture", &profile).unwrap();
    let start = || Agent::new_with_initial_working_dir(provider.fork(), crate::tool::Registry::empty(), None);

    let mut agent = start();
    assert_eq!(agent.provider_model(), "focus");
    assert_eq!(agent.provider_reasoning_effort().as_deref(), Some("high"));
    assert_eq!(agent.runtime_agent_model_overrides(), json!({"swarm": "daily"}));

    Agent::set_launch_model_pinned(true);
    let pinned = start();
    Agent::set_launch_model_pinned(false);
    assert_eq!(pinned.provider_model(), "daily");
    assert_eq!(pinned.provider_reasoning_effort().as_deref(), Some("high"));
    assert_eq!(pinned.model_preset_name().as_deref(), Some("deep"));

    // The choice is stored with the session, so a resume keeps it.
    agent.apply_named_model_preset("deep").unwrap();
    let restored = Session::load(agent.session_id()).unwrap();
    assert_eq!(restored.model_preset.as_deref(), Some("deep"));

    // A stored session without a preset or an effort resumes on its own choices.
    let mut plain = Session::create(None, None);
    plain.model = Some("daily".to_string());
    plain.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "earlier".to_string(),
            cache_control: None,
        }],
    );
    plain.save().unwrap();
    let shared = provider.fork();
    let mut resumed = Agent::new_with_initial_working_dir(shared.clone(), crate::tool::Registry::empty(), None);
    resumed.restore_session(&plain.id).unwrap();
    assert_eq!(resumed.provider_model(), "daily");
    assert_eq!(resumed.provider_reasoning_effort(), None);
    assert_eq!(resumed.model_preset_name(), None);
    // The caller reports the model from the provider it passed in.
    assert_eq!(shared.model(), "daily");
    assert_eq!(shared.reasoning_effort(), None);
    crate::config::Config::invalidate_cache();
}

#[test]
fn applies_every_choice_and_leaves_it_intact_after_rejected_presets() {
    let _sandbox = AuthTestSandbox::new().unwrap();
    let config = serde_json::from_value(json!({
        "base_url": "http://127.0.0.1:1/v1",
        "auth": "none",
        "default_model": "daily",
        "models": [{"id": "daily"}, {"id": "focus"}]
    }))
    .unwrap();
    let provider = crate::provider::external::build_named_openai_compatible_runtime("fixture", &config).unwrap();
    let mut agent = Agent::new_with_initial_working_dir(provider, crate::tool::Registry::empty(), None);
    let selected = serde_json::from_value(json!({
        "model": "focus",
        "effort": "high",
        "roles": {"swarm": "focus", "review": "daily", "judge": "focus", "memory": "inherit", "ambient": "daily"}
    }))
    .unwrap();
    agent.model_preset("focus", &selected, false, false).unwrap();
    assert_eq!(agent.provider_model(), "daily");
    assert_eq!(agent.runtime_agent_model_overrides(), json!({}));
    agent.model_preset("focus", &selected, true, false).unwrap();
    for invalid in [
        json!({"model": "daily", "effort": "low", "roles": {"swarm": "missing"}}),
        json!({"model": "daily", "effort": "low", "roles": {"unknown": "focus"}}),
        json!({"model": "daily", "effort": "missing", "roles": {"swarm": "daily"}}),
    ] {
        assert!(
            agent
                .model_preset("broken", &serde_json::from_value(invalid).unwrap(), true, false)
                .is_err()
        );
    }
    assert_eq!(agent.provider_model(), "focus");
    assert_eq!(agent.provider_reasoning_effort().as_deref(), Some("high"));
    assert_eq!(
        agent.runtime_agent_model_overrides(),
        json!({
            "swarm": "focus", "review": "daily", "judge": "focus", "memory": "inherit", "ambient": "daily"
        })
    );
}
