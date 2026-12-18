//! The prepared-schema cache: a schema is compiled once, found again without
//! its JSON text being built, and never served for a different schema.

use super::repair_recorded;
use serde_json::{Value, json};
fn count_schema(kind: &str) -> Value {
    json!({
        "type": "object",
        "properties": { "count": { "type": kind } },
        "required": ["count"]
    })
}

#[test]
fn a_tool_whose_schema_changes_is_repaired_against_the_new_one() {
    let sent = json!({ "count": "5" });

    let as_integer = repair_recorded(&count_schema("integer"), sent.clone());
    assert_eq!(as_integer.input, json!({ "count": 5 }));
    assert_eq!(as_integer.original, Some(sent.clone()));
    assert!(!as_integer.changes.is_empty());

    let as_string = repair_recorded(&count_schema("string"), sent.clone());
    assert_eq!(as_string.input, sent);
    assert_eq!(as_string.original, None);
    assert!(as_string.changes.is_empty());

    let as_integer_again = repair_recorded(&count_schema("integer"), sent.clone());
    assert_eq!(as_integer_again.input, json!({ "count": 5 }));
}
