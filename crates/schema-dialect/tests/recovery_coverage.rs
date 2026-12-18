//! Does the recovery layer actually cover the providers that need it?
//!
//! The live experiment that closed this loop exercised exactly one route
//! (Antigravity + Gemini). That proves the mechanism works, not that it is
//! *wired* everywhere it is needed, and the recovery code was written before any
//! live loop existed to check it. This runs the same question over every
//! provider dialect at once so a route without recovery is a failing test
//! instead of a discovery during an outage.

use horon_agent_schema_dialect::{RecoveryAction, quirks, registry};

/// Providers whose runtime calls `recover_from_error`, so a construct the
/// provider rejects is learned and retried instead of failing the turn.
///
/// Kept as data next to the assertion below rather than as prose in a commit
/// message: adding a dialect without recovery should require deliberately
/// editing this list, which is the moment to ask whether that route can 400 on
/// a schema.
const DIALECTS_WITH_RUNTIME_RECOVERY: &[&str] = &["gemini", "antigravity-claude", "antigravity-bridge", "openai"];

/// The classifier must produce an actionable, non-looping recovery for every
/// dialect that has runtime recovery wired.
///
/// A dialect whose `recover_from_error` returns `NotSchemaRelated` for a real
/// rejection would make the retry dead code on that route, which is exactly the
/// failure the single-route live test could not see.
#[test]
fn each_recovering_dialect_learns_retries_once_then_refuses_to_loop() {
    for id in DIALECTS_WITH_RUNTIME_RECOVERY {
        let spec = registry::by_id(id).expect("registered dialect");
        // Isolate per dialect so one case cannot consume another's "new
        // information" signal.
        let dir = tempfile::tempdir().expect("tempdir");
        quirks::use_test_path(dir.path().join(format!("{id}.json")));

        // The real shape these routes return, from issue #754.
        let rejection = format!(
            "{} generateContent failed (HTTP 400 Bad Request): {{\"error\":{{\"code\":400,\
             \"message\":\"Invalid JSON payload received. Unknown name \\\"vendorThing\\\" at \
             'request.tools[0].function_declarations[3].parameters.properties[0].value': Cannot \
             find field.\",\"status\":\"INVALID_ARGUMENT\"}}}}",
            id
        );

        match horon_agent_schema_dialect::recover_from_error(&rejection, spec) {
            RecoveryAction::RetryWithoutConstruct { description } => assert!(
                description.contains("vendorThing"),
                "dialect `{id}` must name what it learned: {description}"
            ),
            other => panic!("dialect `{id}` cannot recover from a real rejection: {other:?}"),
        }

        // Learned, so normalization now strips it without a request.
        assert!(
            quirks::learned_for(id)
                .rejected_keywords
                .iter()
                .any(|k| k == "vendorThing"),
            "dialect `{id}` did not persist what it learned"
        );

        // And the same rejection again must not retry forever.
        assert!(
            matches!(
                horon_agent_schema_dialect::recover_from_error(&rejection, spec),
                RecoveryAction::Unrecoverable { .. }
            ),
            "dialect `{id}` would retry the same construct in a loop"
        );
    }
}
