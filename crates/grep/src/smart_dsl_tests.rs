use super::*;

#[test]
fn parses_basic_colon_dsl() {
    let query = parse_smart_query([
        "subject:auth_status",
        "relation:rendered",
        "support:ui",
        "support:status",
    ])
    .unwrap();

    assert_eq!(
        query,
        SmartQuery {
            subject: "auth_status".to_string(),
            relation: Relation::Rendered,
            support: vec!["ui".to_string(), "status".to_string()],
            kind: None,
            path_hint: None,
        }
    );
}

#[test]
fn parses_equals_dsl_and_optional_fields() {
    let query = parse_smart_query([
        "subject=provider_name",
        "relation=comes_from",
        "kind=code",
        "path=src/provider",
    ])
    .unwrap();

    assert_eq!(query.subject, "provider_name");
    assert_eq!(query.relation, Relation::ComesFrom);
    assert_eq!(query.kind.as_deref(), Some("code"));
    assert_eq!(query.path_hint.as_deref(), Some("src/provider"));
}

#[test]
fn parses_kind_and_path_hint() {
    let query = parse_smart_query(["subject:auth_status", "relation:rendered", "kind:code", "path:src/tui"]).unwrap();

    assert_eq!(query.kind.as_deref(), Some("code"));
    assert_eq!(query.path_hint.as_deref(), Some("src/tui"));
}

#[test]
fn rejects_duplicate_kind() {
    let err = parse_smart_query(["subject:auth_status", "relation:rendered", "kind:code", "kind:docs"]).unwrap_err();
    assert_eq!(err, ParseError::DuplicateKey("kind"));
}

#[test]
fn rejects_missing_subject() {
    let err = parse_smart_query(["relation:rendered"]).unwrap_err();
    assert_eq!(err, ParseError::MissingSubject);
}

#[test]
fn rejects_missing_relation() {
    let err = parse_smart_query(["subject:auth_status"]).unwrap_err();
    assert_eq!(err, ParseError::MissingRelation);
}

#[test]
fn rejects_unknown_keys() {
    let err = parse_smart_query(["subject:auth_status", "relation:rendered", "foo:bar"]).unwrap_err();
    assert_eq!(err, ParseError::InvalidTerm("foo:bar".to_string()));
}
