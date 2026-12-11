//! Prompt cache policy tests for the direct OpenAI-compatible provider.
//!
//! Key identity and the per-host fields are body-level rules, so these tests
//! build bodies directly instead of driving a server. The Anthropic rejection
//! ladder drives a loopback server in `chat::tests`.

use super::*;
use crate::test_support::{MockServer, Reply};
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn anthropic_cache_control_rejection_retries_without_breakpoints_and_latches() {
    let server = MockServer::start_sequence(vec![
        Reply::status(400, r#"{"error":{"message":"unknown field cache_control"}}"#),
        Reply::status(200, ""),
    ]);
    let provider = OpenAiCompatibleProvider::new(
        format!("{}/v1", server.url),
        ChatAuth::None,
        None,
        "claude-sonnet-4-5",
        vec!["claude-sonnet-4-5".to_string()],
    )
    .expect("provider")
    .with_wire(WireProtocol::AnthropicMessages);

    let stream = provider
        .complete(&[Message::user("hi")], &[], "system", None)
        .await
        .expect("the retry succeeds");
    drop(stream);

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "one rejection and one retry");
    assert!(requests[0].body.contains("cache_control"), "{}", requests[0].body);
    assert!(!requests[1].body.contains("cache_control"), "{}", requests[1].body);

    let stream = provider
        .complete(&[Message::user("next")], &[], "system", None)
        .await
        .expect("the next turn runs");
    drop(stream);
    assert_eq!(server.requests().len(), 3);
    assert!(!server.requests()[2].body.contains("cache_control"));
}

#[tokio::test]
async fn anthropic_cache_ttl_rejection_drops_ttl_then_breakpoints() {
    let server = MockServer::start_sequence(vec![
        Reply::status(400, r#"{"error":{"message":"unknown field cache_control"}}"#),
        Reply::status(400, r#"{"error":{"message":"unknown field cache_control"}}"#),
        Reply::status(200, ""),
    ]);
    let provider = OpenAiCompatibleProvider::new(
        format!("{}/v1", server.url),
        ChatAuth::None,
        None,
        "claude-sonnet-4-5",
        vec!["claude-sonnet-4-5".to_string()],
    )
    .expect("provider")
    .with_wire(WireProtocol::AnthropicMessages)
    .with_anthropic_cache_retention(AnthropicCacheRetention::Long);

    let stream = provider
        .complete(&[Message::user("hi")], &[], "system", None)
        .await
        .expect("the second retry succeeds");
    drop(stream);

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "ttl, breakpoints, then success");
    assert!(requests[0].body.contains("\"ttl\":\"1h\""), "{}", requests[0].body);
    assert!(
        requests[0]
            .header("anthropic-beta")
            .is_some_and(|value| value.contains("extended-cache-ttl-2025-04-11")),
        "the beta header rides with the ttl"
    );
    assert!(requests[1].body.contains("cache_control"), "{}", requests[1].body);
    assert!(!requests[1].body.contains("\"ttl\""), "{}", requests[1].body);
    assert!(requests[1].header("anthropic-beta").is_none());
    assert!(!requests[2].body.contains("cache_control"), "{}", requests[2].body);
}

const QA_KEY: &str = "sk-test-secret";

pub(super) fn cache_context(root: &str) -> ProviderRequestContext {
    ProviderRequestContext {
        session_id: Some(format!("{root}-session")),
        parent_session_id: None,
        cache_root_id: Some(root.to_string()),
        ..Default::default()
    }
}

pub(super) fn prompt_tool() -> ToolDefinition {
    ToolDefinition::new("read", "Read a file.", json!({ "type": "object" }))
}

fn build_body(
    provider: &OpenAiCompatibleProvider,
    messages: &[Message],
    tools: &[ToolDefinition],
    system: &str,
    context: Option<&ProviderRequestContext>,
) -> Value {
    serde_json::from_slice(&provider.build_body(messages, tools, system, context).0).expect("the body is JSON")
}

/// The lineage key is the session identity, so it is a bounded, non-empty string.
pub(super) fn is_prompt_cache_key(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|key| !key.is_empty() && key.chars().count() <= 64)
}

fn openai_provider(model: &str) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::new(
        "https://api.openai.com/v1",
        ChatAuth::Bearer,
        Some(QA_KEY.to_string()),
        model,
        vec![model.to_string()],
    )
    .expect("provider")
}

fn with_host(host: &str) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::new(
        format!("https://{host}/v1"),
        ChatAuth::None,
        None,
        "m",
        vec!["m".to_string()],
    )
    .expect("provider")
}

fn options_resolver() -> PromptCacheOptionsResolver {
    Arc::new(|model: &str| {
        model.starts_with("gpt-5.6").then_some(PromptCacheOptions {
            mode: PromptCacheMode::Explicit,
            ttl: "30m",
        })
    })
}

fn has_breakpoint(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.contains_key("prompt_cache_breakpoint") || object.values().any(has_breakpoint),
        Value::Array(items) => items.iter().any(has_breakpoint),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Key identity

#[test]
fn prompt_cache_key_is_stable_across_turns_system_and_tool_changes() {
    let provider = openai_provider("gpt-5.1");
    let context = cache_context("root-a");
    let tools = vec![prompt_tool()];
    let first = build_body(
        &provider,
        &[Message::user("first question")],
        &tools,
        "You are horon.",
        Some(&context),
    );

    // A retry or a schema-recovery rebuild changes the body the key used to be
    // derived from; the slot must not move.
    let mut changed_tools = tools.clone();
    changed_tools.push(ToolDefinition::new(
        "write",
        "Write a file.",
        json!({ "type": "object" }),
    ));
    let retried = build_body(
        &provider,
        &[Message::user("first question"), Message::user("second question")],
        &changed_tools,
        "You are horon, revised.",
        Some(&context),
    );

    assert!(is_prompt_cache_key(&first["prompt_cache_key"]), "{first}");
    assert_eq!(
        first["prompt_cache_key"], retried["prompt_cache_key"],
        "a retry keeps one lineage slot"
    );
}

#[test]
fn prompt_cache_key_differs_between_lineages_and_scope_kinds() {
    let provider = openai_provider("gpt-5.1");
    let tools = vec![prompt_tool()];
    let messages = [Message::user("hi")];

    let a = build_body(&provider, &messages, &tools, "s", Some(&cache_context("root-a")));
    let b = build_body(&provider, &messages, &tools, "s", Some(&cache_context("root-b")));
    assert_ne!(a["prompt_cache_key"], b["prompt_cache_key"]);
    assert!(is_prompt_cache_key(&a["prompt_cache_key"]));

    // Without a lineage root the issuing session is the scope.
    let session_only = ProviderRequestContext {
        session_id: Some("session-1".to_string()),
        parent_session_id: None,
        cache_root_id: None,
        ..Default::default()
    };
    let by_session = build_body(&provider, &messages, &tools, "s", Some(&session_only));
    assert_eq!(by_session["prompt_cache_key"], json!("session-1"));
}

#[test]
fn prompt_cache_key_is_absent_without_a_scope_or_when_disabled() {
    let provider = openai_provider("gpt-5.1");
    let messages = [Message::user("hi")];
    let empty_scope = ProviderRequestContext::default();

    let no_scope = build_body(&provider, &messages, &[], "s", Some(&empty_scope));
    assert!(no_scope.get("prompt_cache_key").is_none(), "{no_scope}");
    let no_context = build_body(&provider, &messages, &[], "s", None);
    assert!(no_context.get("prompt_cache_key").is_none(), "{no_context}");

    let disabled = provider.with_prompt_cache_key_policy(Some(false));
    let body = build_body(&disabled, &messages, &[], "s", Some(&cache_context("root-a")));
    assert!(body.get("prompt_cache_key").is_none(), "{body}");
}

#[test]
fn prompt_cache_key_defaults_off_for_unknown_hosts_and_on_for_known_ones() {
    let messages = [Message::user("hi")];
    let context = cache_context("root-a");

    let openrouter = build_body(&with_host("openrouter.ai"), &messages, &[], "s", Some(&context));
    assert!(is_prompt_cache_key(&openrouter["prompt_cache_key"]), "{openrouter}");

    let unknown = build_body(&with_host("llm.example.com"), &messages, &[], "s", Some(&context));
    assert!(unknown.get("prompt_cache_key").is_none(), "{unknown}");

    // The policy can force the field onto a strict host or off a known one.
    let forced = with_host("llm.example.com").with_prompt_cache_key_policy(Some(true));
    let forced_body = build_body(&forced, &messages, &[], "s", Some(&context));
    assert!(is_prompt_cache_key(&forced_body["prompt_cache_key"]), "{forced_body}");
}

#[test]
fn prompt_cache_key_is_shared_by_a_fork_and_across_threads() {
    let provider = Arc::new(openai_provider("gpt-5.1"));
    let context = cache_context("root-a");
    let messages = [Message::user("hi")];

    let forked = provider.clone_for_fork();
    let parent = build_body(&provider, &messages, &[], "s", Some(&context));
    let child = build_body(&forked, &messages, &[], "s", Some(&context));
    assert_eq!(parent["prompt_cache_key"], child["prompt_cache_key"]);

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let provider = Arc::clone(&provider);
            let context = context.clone();
            let messages = messages.clone();
            std::thread::spawn(move || {
                (0..50)
                    .map(|_| {
                        let body = build_body(&provider, &messages, &[], "s", Some(&context));
                        body["prompt_cache_key"].clone()
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let keys: Vec<Value> = handles
        .into_iter()
        .flat_map(|handle| handle.join().expect("worker"))
        .collect();
    assert!(keys.iter().all(is_prompt_cache_key), "{keys:?}");
    assert!(
        keys.windows(2).all(|pair| pair[0] == pair[1]),
        "every request in one lineage shares one key"
    );
}

// ---------------------------------------------------------------------------
// Retention and options

fn retention_resolver() -> PromptCacheRetentionResolver {
    Arc::new(|model: &str| (model == "gpt-5.1").then(|| "24h".to_string()))
}

#[test]
fn prompt_cache_retention_is_sent_only_to_the_official_openai_host() {
    let messages = [Message::user("hi")];
    let body_at = |base_url: &str, model: &str| {
        let provider = OpenAiCompatibleProvider::new(base_url, ChatAuth::None, None, model, vec![model.to_string()])
            .expect("provider")
            .with_prompt_cache_retention_resolver(retention_resolver());
        build_body(&provider, &messages, &[], "s", None)
    };

    assert_eq!(
        body_at("https://api.openai.com/v1", "gpt-5.1")["prompt_cache_retention"],
        json!("24h")
    );
    assert!(
        body_at("https://openrouter.ai/api/v1", "gpt-5.1")
            .get("prompt_cache_retention")
            .is_none(),
        "a gateway is not the official endpoint"
    );
    assert!(
        body_at("https://api.openai.com/v1", "gpt-5.6")
            .get("prompt_cache_retention")
            .is_none(),
        "the resolver decides per model"
    );
    // A switched model re-evaluates the resolver instead of keeping the old value.
    let provider = OpenAiCompatibleProvider::new(
        "https://api.openai.com/v1",
        ChatAuth::None,
        None,
        "gpt-5.6",
        vec!["gpt-5.1".to_string()],
    )
    .expect("provider")
    .with_prompt_cache_retention_resolver(retention_resolver());
    provider.set_model("gpt-5.1").expect("model switch");
    let switched = build_body(&provider, &messages, &[], "s", None);
    assert_eq!(switched["prompt_cache_retention"], json!("24h"), "{switched}");
}

#[test]
fn prompt_cache_options_and_breakpoints_are_sent_to_the_official_host() {
    let provider = openai_provider("gpt-5.6").with_prompt_cache_options_resolver(Some(options_resolver()));
    let body = build_body(
        &provider,
        &[Message::user("hi")],
        &[],
        "system prompt",
        Some(&cache_context("root-a")),
    );

    assert_eq!(
        body["prompt_cache_options"],
        json!({ "mode": "explicit", "ttl": "30m" })
    );
    assert_eq!(
        body["messages"][0]["content"][0]["prompt_cache_breakpoint"],
        json!({ "mode": "explicit" })
    );
    assert_eq!(
        body["messages"][1]["content"][0]["prompt_cache_breakpoint"],
        json!({ "mode": "explicit" })
    );
}

#[test]
fn prompt_cache_options_are_absent_on_other_hosts_and_other_models() {
    let messages = [Message::user("hi")];
    let context = cache_context("root-a");
    let options = Some(options_resolver());

    let gateway = with_host("openrouter.ai").with_prompt_cache_options_resolver(options.clone());
    let on_gateway = build_body(&gateway, &messages, &[], "s", Some(&context));
    assert!(on_gateway.get("prompt_cache_options").is_none(), "{on_gateway}");
    assert!(!has_breakpoint(&on_gateway), "{on_gateway}");

    let older = openai_provider("gpt-5.5").with_prompt_cache_options_resolver(options);
    let on_older = build_body(&older, &messages, &[], "s", Some(&context));
    assert!(on_older.get("prompt_cache_options").is_none(), "{on_older}");
    assert!(!has_breakpoint(&on_older), "{on_older}");
}

#[test]
fn extra_body_overrides_generated_prompt_cache_fields() {
    let provider = openai_provider("gpt-5.6")
        .with_prompt_cache_options_resolver(Some(options_resolver()))
        .with_extra_body(json!({
            "prompt_cache_key": "profile-key",
            "prompt_cache_options": { "mode": "implicit", "ttl": "1h" }
        }));
    let body = build_body(
        &provider,
        &[Message::user("hi")],
        &[],
        "s",
        Some(&cache_context("root-a")),
    );
    assert_eq!(body["prompt_cache_key"], json!("profile-key"));
    assert_eq!(body["prompt_cache_options"], json!({ "mode": "implicit", "ttl": "1h" }));
    assert!(!has_breakpoint(&body), "implicit mode carries no breakpoints");
}

#[test]
fn prompt_cache_breakpoints_follow_responses_input_boundaries() {
    let provider = openai_provider("gpt-5.6")
        .with_wire(WireProtocol::Responses)
        .with_prompt_cache_options_resolver(Some(options_resolver()));
    let body = build_body(
        &provider,
        &[Message::user("hi"), Message::assistant_text("hello")],
        &[],
        "system prompt",
        Some(&cache_context("root-a")),
    );

    assert_eq!(
        body["prompt_cache_options"],
        json!({ "mode": "explicit", "ttl": "30m" })
    );
    let input = body["input"].as_array().expect("input items");
    assert!(
        input
            .iter()
            .any(|item| item["prompt_cache_breakpoint"]["mode"] == json!("explicit")
                || item["content"].as_array().is_some_and(|blocks| blocks
                    .iter()
                    .any(|block| block.get("prompt_cache_breakpoint").is_some()))),
        "{body}"
    );
}
