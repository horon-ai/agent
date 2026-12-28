use super::*;
/// A model that streams `null` (or another non-object) for a tool's
/// arguments must get a validation error and schema correction, not a tool
/// run with silently empty arguments.
#[test]
fn tool_call_keeps_explicit_non_object_streamed_input_for_validation() {
    for (raw, kind) in [
        ("null", "null"),
        ("{\"command\":\"echo a", "not complete JSON"),
        ("20", "number"),
        ("false", "boolean"),
        ("[]", "array"),
        ("\"oops\"", "string"),
    ] {
        let call = ToolCall {
            id: "call_non_object".to_string(),
            name: "bash".to_string(),
            input: ToolCall::parse_streamed_input_to_object(raw),
            intent: None,
            thought_signature: None,
        };
        let error = call
            .validation_error()
            .unwrap_or_else(|| panic!("{raw:?} must be rejected"));
        assert!(
            error.contains("arguments must be a JSON object") && error.contains(kind),
            "{raw:?}: {error}"
        );
    }
}

#[test]
fn redact_secrets_redacts_known_direct_token_formats() {
    let input = "access=sk-ant-oat01-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\nopenrouter=sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789\ngithub=ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123\n";
    let out = redact_secrets(input);
    assert!(!out.contains("sk-ant-oat01-"));
    assert!(!out.contains("sk-or-v1-"));
    assert!(!out.contains("ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123"));
    assert!(out.matches("[REDACTED_SECRET]").count() >= 3);
}

#[test]
fn redact_secrets_knows_the_keys_of_common_services() {
    let body = "Ab3".repeat(16);
    for prefix in [
        "sk-proj-",
        "sk-svcacct-",
        "sk-",
        "gho_",
        "ghs_",
        "glpat-",
        "hf_",
        "sk_live_",
        "rk_live_",
        "whsec_",
        "xapp-1-",
    ] {
        let key = format!("{prefix}{body}");
        for text in [format!("the key is {key}."), format!("키{key}를 씀")] {
            assert!(
                !redact_secrets(&text).contains(&body),
                "{prefix}: {}",
                redact_secrets(&text)
            );
        }
    }
    let npm = format!("npm_{}", &body[..36]);
    assert_eq!(redact_secrets(&npm), "[REDACTED_SECRET]");
    assert_eq!(
        redact_secrets(concat!("temp=ASIA", "ABCDEFGHIJKLMNOP")),
        "temp=[REDACTED_SECRET]"
    );
    assert_eq!(
        redact_secrets("-----BEGIN ENCRYPTED PRIVATE KEY-----\nsecret-material\n-----END ENCRYPTED PRIVATE KEY-----"),
        "[REDACTED_SECRET]"
    );
    assert_eq!(
        redact_secrets("DB: postgres://app:hunter2@db.example.com:5432/app?x=1"),
        "DB: postgres://app:[REDACTED_SECRET]@db.example.com:5432/app?x=1"
    );
    assert_eq!(
        redact_secrets("http://user:hunter2@[::1]:8080/api"),
        "http://user:[REDACTED_SECRET]@[::1]:8080/api"
    );
    for plain in [
        "class=\"sk-loading-spinner-with-a-long-name\"",
        "task-abcdefghijklmnopqrstuvwxyz0123456789",
        "postgres://$USER:${PASS}@db/app and https://example.com:8080/@scope/pkg",
        "ssh://git@example.com:22/a.git, http://localhost:3000 for a@b.example",
        "http://localhost:3000?email=alice@example.com",
        "https://example.com:8443#section@v2",
        "https://example.com?filter=owner:alice@corp.com",
        "[http://localhost:3000](mailto:alice@example.com)",
        concat!("ASIA", "CENTRALPRODUCTION"),
        "npm_config_registry and hf_transfer",
    ] {
        assert_eq!(redact_secrets(plain), plain);
    }
}

#[test]
fn redact_secrets_redacts_bearer_jwt_aws_and_private_keys() {
    let input = concat!(
        "Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789\n",
        // Split so the repo secret scanner does not flag this synthetic key.
        "aws=AKIA",
        "ABCDEFGHIJKLMNOP\n",
        "jwt=eyJabcdefghijk.abcdefghijkl.abcdefghijkl\n",
        "-----BEGIN PRIVATE KEY-----\nsecret-material\n-----END PRIVATE KEY-----\n",
    );
    let out = redact_secrets(input);
    assert!(!out.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
    assert!(!out.contains(concat!("AKIA", "ABCDEFGHIJKLMNOP")));
    assert!(!out.contains("eyJabcdefghijk"));
    assert!(!out.contains("secret-material"));
    assert!(out.matches("[REDACTED_SECRET]").count() >= 4);
}

#[test]
fn redact_secrets_masks_inline_and_json_credentials_without_breaking_prose() {
    let raw = concat!(
        "inline api_key=my_inline_secret_123456 and quoted password=\"p@ss w0rd\" ",
        "url=https://example.test/cb?access_token=tok_abc_123&ok=1 ",
        "json={\"api_key\":\"json_secret_value_999\",\"authorization\":\"Basic dXNlcjpwYXNz\"} ",
        "escaped={\\\"client_secret\\\":\\\"escaped_secret_456\\\"} ",
        "safe_config: token_count=5 api_key_env=\"OPENAI_API_KEY\" Error: invalid token: expected string"
    );
    let redacted = crate::message::redact_secrets(raw);
    for secret in [
        "my_inline_secret_123456",
        "p@ss w0rd",
        "tok_abc_123",
        "json_secret_value_999",
        "Basic dXNlcjpwYXNz",
        "escaped_secret_456",
    ] {
        assert!(!redacted.contains(secret), "leaked {secret}: {redacted}");
    }
    assert!(redacted.contains("&ok=1"), "URL param lost: {redacted}");
    assert!(redacted.contains("token_count=5"), "{redacted}");
    assert!(redacted.contains("api_key_env=\"OPENAI_API_KEY\""), "{redacted}");
    assert!(
        redacted.contains("Error: invalid token: expected string"),
        "prose damaged: {redacted}"
    );
    let json_slice = redacted
        .split("json=")
        .nth(1)
        .and_then(|rest| rest.split(" escaped=").next())
        .expect("json slice");
    let parsed: serde_json::Value = serde_json::from_str(json_slice)
        .unwrap_or_else(|err| panic!("valid JSON after redaction ({err}): {json_slice} | full={redacted}"));
    assert_eq!(parsed["api_key"], "[REDACTED_SECRET]");
    assert_eq!(parsed["authorization"], "[REDACTED_SECRET]");
}

#[test]
fn strip_ansi_escape_sequences_handles_8bit_c1_string_terminators() {
    let raw = "결과: \u{9d}8;;https://example.com\u{9c}한글링크\u{9d}8;;\u{9c} \u{9b}31m끝\u{9b}0m";
    assert_eq!(strip_ansi_escape_sequences(raw), "결과: 한글링크 끝");
}
