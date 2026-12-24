//! Every v2 builder is validated against the vendored `schema-v2.0.0-alpha.16`
//! `$defs` entry it produces, plus the IS-1/IS-6/IS-12/IS-15 rules that schema
//! validation cannot express.

use super::super::auth::AUTH_METHOD_CREDENTIALS;
use super::super::util::ACP_PROTOCOL_VERSION;
use super::negotiate::{ACP_V2_PROTOCOL_VERSION, AcpVersion, InitError, select};
use super::shapes::initialize_response;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const SCHEMA_JSON: &str = include_str!("../../../../tests/fixtures/acp/schema-v2.0.0-alpha.16.json");

fn validator(def_name: &str) -> Arc<jsonschema::Validator> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().expect("the v2 schema cache is not poisoned");
    if let Some(cached) = cache.get(def_name) {
        return Arc::clone(cached);
    }
    let schema: Value = serde_json::from_str(SCHEMA_JSON).expect("the vendored v2 schema is valid JSON");
    let defs = schema.get("$defs").cloned().expect("the vendored v2 schema has $defs");
    let wrapper = json!({ "$ref": format!("#/$defs/{def_name}"), "$defs": defs });
    let compiled = Arc::new(jsonschema::validator_for(&wrapper).expect("the v2 $def compiles"));
    cache.insert(def_name.to_string(), Arc::clone(&compiled));
    compiled
}

#[track_caller]
pub(super) fn assert_matches(def_name: &str, value: &Value) {
    if let Err(error) = validator(def_name).validate(value) {
        panic!("{def_name} rejected {value}: {error}");
    }
}

#[track_caller]
pub(super) fn assert_update_matches(update: &Value) {
    assert_matches("SessionUpdate", update);
    assert_matches(
        "UpdateSessionNotification",
        &json!({ "sessionId": "sess-1", "update": update }),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    V1,
    V2,
    Invalid,
    Unsupported,
}

#[track_caller]
fn check_selection(params: &Value, v2_enabled: bool, expect: Expect, label: &str) {
    let actual = select(params, v2_enabled);
    let matched = match (&actual, expect) {
        (Ok(AcpVersion::V1), Expect::V1) => true,
        (Ok(AcpVersion::V2), Expect::V2) => true,
        (Err(InitError::InvalidParams(_)), Expect::Invalid) => true,
        (
            Err(InitError::Unsupported {
                requested: 0,
                supported,
            }),
            Expect::Unsupported,
        ) => supported == &[1, ACP_V2_PROTOCOL_VERSION],
        _ => false,
    };
    assert!(
        matched,
        "{label}: expected {expect:?} with v2 {v2_enabled}, got {actual:?}"
    );
}

#[test]
fn select_table() {
    let info = json!({ "name": "client", "title": "Client", "version": "1.0.0" });
    let with_info = |version: Value| json!({ "protocolVersion": version, "info": info });
    let cases: [(&str, Value, Expect, Expect); 9] = [
        ("1", with_info(json!(1)), Expect::V1, Expect::V1),
        ("2", with_info(json!(2)), Expect::V2, Expect::V1),
        ("3", with_info(json!(3)), Expect::V2, Expect::V1),
        ("65535", with_info(json!(65535)), Expect::V2, Expect::V1),
        ("0", with_info(json!(0)), Expect::Unsupported, Expect::V1),
        ("\"2\"", with_info(json!("2")), Expect::Invalid, Expect::Invalid),
        ("missing", json!({ "info": info }), Expect::Invalid, Expect::Invalid),
        ("70000", with_info(json!(70000)), Expect::Invalid, Expect::Invalid),
        (
            "2 without info",
            json!({ "protocolVersion": 2 }),
            Expect::Invalid,
            Expect::V1,
        ),
    ];
    for (label, params, v2_on, v2_off) in &cases {
        check_selection(params, true, *v2_on, label);
        check_selection(params, false, *v2_off, label);
    }
    assert_eq!(
        ACP_PROTOCOL_VERSION, 1,
        "the v1 surface a disabled switch falls back to"
    );
    assert_eq!(ACP_V2_PROTOCOL_VERSION, 2);

    let invalid = select(&json!({ "protocolVersion": "2" }), true).expect_err("bad version");
    let rpc = invalid.to_rpc();
    assert_eq!(rpc.code, -32602);
    let unsupported = select(&with_info(json!(0)), true).expect_err("no common version");
    let rpc = unsupported.to_rpc();
    assert_eq!(rpc.code, -32022);
    assert_eq!(rpc.message, "Unsupported protocol version");
    assert_eq!(rpc.data, Some(json!({ "requested": 0, "supported": [1, 2] })));
}

#[test]
fn initialize_response_matches_schema() {
    for profile in [
        super::super::util::AcpProfile::Standard,
        super::super::util::AcpProfile::Extended,
        super::super::util::AcpProfile::Full,
    ] {
        assert_matches("InitializeResponse", &initialize_response(profile, true));
        assert_matches("InitializeResponse", &initialize_response(profile, false));
    }

    let response = initialize_response(super::super::util::AcpProfile::Standard, true);
    assert_eq!(response["protocolVersion"], 2);
    assert_eq!(response["info"]["name"], "horon-agent");
    assert_eq!(response["info"]["title"], "HoronAgent");
    assert_eq!(response["info"]["version"], horon_agent_build_meta::semver());
    assert_eq!(
        response["capabilities"]["session"]["prompt"],
        json!({ "image": {}, "audio": {}, "embeddedContext": {} })
    );
    assert_eq!(
        response["capabilities"]["session"]["mcp"],
        json!({ "stdio": {}, "http": {} })
    );
    assert_eq!(response["capabilities"]["session"]["delete"], json!({}));
    assert_eq!(response["capabilities"]["session"]["additionalDirectories"], json!({}));
    for removed in [
        "loadSession",
        "promptCapabilities",
        "mcpCapabilities",
        "sessionCapabilities",
    ] {
        assert!(
            response["capabilities"].get(removed).is_none(),
            "{removed} is gone on v2: {response}"
        );
    }
    assert!(response["capabilities"].get("_meta").is_none());
    assert_eq!(
        response["authMethods"],
        json!([{
            "methodId": AUTH_METHOD_CREDENTIALS,
            "type": "agent",
            "name": "Use HoronAgent login",
            "description": "Uses the OpenAI-compatible provider profile configured in [providers.<name>]. Run 'horon-agent provider add' to create one.",
        }])
    );

    let without_http = initialize_response(super::super::util::AcpProfile::Standard, false);
    assert!(without_http["capabilities"]["session"]["mcp"].get("http").is_none());
    assert_eq!(without_http["authMethods"].as_array().unwrap().len(), 1);
}
