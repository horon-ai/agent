use std::fs;
use std::path::PathBuf;

use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::*;
use horon_agent_session_types::StoredMessage;
use horon_agent_time::Timestamp;
use serde_json::{Value, json};

mod support;

fn ts(secs: i64) -> Timestamp {
    Timestamp::from_timestamp(secs, 0).expect("timestamp")
}

fn session() -> SessionId {
    SessionId::parse("sess-1").expect("session id")
}

fn eid(byte: u8) -> EventId {
    EventId::parse(format!("00000000-0000-4000-8000-0000000000{byte:02x}")).expect("event id")
}

fn origin() -> OriginId {
    OriginId::parse("11111111-1111-4111-8111-111111111111").expect("origin id")
}

fn stored(id: &str, text: &str) -> StoredMessage {
    StoredMessage {
        original_input: None,
        arg_repairs: None,
        degradations: None,
        turn_start: false,
        id: id.to_string(),
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    }
}

fn metadata() -> SessionMetadata {
    SessionMetadata {
        title: Some("example".to_string()),
        created_at: ts(1_700_000_000),
        updated_at: ts(1_700_000_100),
        ..Default::default()
    }
}

fn payload_for(kind: KnownEventKind) -> Value {
    match kind {
        KnownEventKind::SessionCreated => json!(SessionCreatedPayload {
            branch_root: false,
            reset_provenance: None,
            metadata: metadata(),
        }),
        KnownEventKind::MessageAppended => json!(MessageAppendedPayload {
            message: stored("m-1", "hello"),
        }),
        KnownEventKind::MessageRevised => json!(MessageRevisedPayload {
            target_event_id: eid(2),
            replacement: stored("m-1", "edited"),
        }),
        KnownEventKind::MetadataChanged => json!(MetadataChangedPayload {
            metadata: metadata(),
            resume_key: None,
        }),
        KnownEventKind::Compacted => json!(CompactedPayload {
            summary_text: "summary".to_string(),
            source_head_id: Some(eid(9)),
            covered_through_event_id: eid(8),
            source_prefix_digest: sha256_hex(b"covered"),
            first_kept_event_id: Some(eid(9)),
            prior_compaction_id: None,
            provider: "openai".to_string(),
            model: "gpt-x".to_string(),
            route: "openai-api".to_string(),
            settings_digest: sha256_hex(b"settings"),
            generation: 3,
            input_tokens: Some(1000),
            output_tokens: Some(120),
            outcome: CompactionOutcome::Summary,
            native_window: Vec::new(),
            restoration: Some(RestorationManifest {
                entries: vec![RestorationEntry {
                    path: "AGENTS.md".to_string(),
                    kind: "file".to_string(),
                    note: None,
                }],
                total_bytes: 4096,
            }),
        }),
        KnownEventKind::CompactionBlocked => json!(CompactionBlockedPayload {
            source_head_id: Some(eid(9)),
            source_digest: sha256_hex(b"source"),
            provider: "openai".to_string(),
            model: "gpt-x".to_string(),
            route: "openai-api".to_string(),
            settings_digest: sha256_hex(b"settings"),
            generation: 4,
            reason: CompactionBlockedReason::ContextRecoveryBlocked,
            detail: None,
        }),
        KnownEventKind::ArchiveChanged => json!(ArchiveChangedPayload {
            archived: true,
            reason: Some("user".to_string()),
        }),
        KnownEventKind::AuxiliaryRecorded => json!(AuxiliaryRecordedPayload::ReplayEvent {
            schema_version: 1,
            value: json!({"b": 2, "a": 1}),
        }),
    }
}

fn parent_for(kind: KnownEventKind) -> Option<EventId> {
    match kind {
        KnownEventKind::SessionCreated => None,
        _ => Some(eid(0)),
    }
}

fn draft(kind: KnownEventKind, payload: Value) -> EventDraft {
    EventDraft::new(
        session(),
        eid(1),
        parent_for(kind),
        origin(),
        ts(1_700_000_000),
        EventKind::new(kind),
        payload,
    )
}

fn scratch(name: &str) -> PathBuf {
    support::temp_root(&format!("horon-session-store-contract-{name}"))
}

#[test]
fn all_known_kinds_roundtrip_through_the_canonical_line() {
    for kind in KnownEventKind::ALL {
        let payload = payload_for(kind);
        let sealed = draft(kind, payload.clone()).seal().expect("seal");
        assert!(sealed.blob().is_none(), "{kind:?} should stay inline");
        let envelope = sealed.envelope().clone();
        assert_eq!(envelope.content_hash.len(), 64);
        assert!(
            envelope
                .content_hash
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "content hash must be lowercase hex"
        );
        assert_eq!(envelope.require_projectable().expect("projectable"), kind);

        let line = encode_record_line(&envelope).expect("encode");
        assert_eq!(line.last().copied(), Some(b'\n'));
        let decoded = decode_record_line(&line).expect("decode");
        assert_eq!(decoded, envelope);
        assert_eq!(encode_record_line(&decoded).expect("re-encode"), line);
        assert_eq!(
            canonical_json(decoded.payload_value().expect("payload")).expect("canonical"),
            canonical_json(&payload).expect("canonical")
        );
        assert!(decoded.verify_hash().is_ok());
    }
}

#[test]
fn an_oversized_record_is_externalized_to_a_blob_and_hydrates_back() {
    let big = "x".repeat(MAX_RECORD_BYTES + 1024);
    let payload = json!({"archived": false, "tool_result": big, "tool_use_id": "t-1"});
    let sealed = draft(KnownEventKind::ArchiveChanged, payload.clone())
        .seal()
        .expect("seal");
    let (envelope, blob) = sealed.into_parts();
    let blob = blob.expect("payload must be externalized");

    let reference = envelope.payload_ref.clone().expect("payload_ref");
    assert!(envelope.payload.is_none());
    assert_eq!(reference.encoding, PayloadEncoding::CanonicalJson);
    assert_eq!(reference.size, blob.len() as u64);
    assert_eq!(reference.sha256, sha256_hex(&blob));
    assert_eq!(envelope.body().expect("body"), EventBody::Blob);

    let stored_line = encode_record_line(&envelope).expect("encode");
    assert!(stored_line.len() <= MAX_RECORD_BYTES);

    let hydrated = envelope.hydrate_from_blob(&blob).expect("hydrate");
    assert_eq!(hydrated.payload, canonicalize_value(&payload));
    assert_eq!(hydrated.content_hash, envelope.content_hash);
    assert_eq!(hydrated.canonical_json, envelope.canonical_json().expect("canonical"));
    assert_eq!(encode_record_line(&envelope).expect("re-encode"), stored_line);
    assert_eq!(
        decode_record_line(&stored_line).expect("decode"),
        envelope,
        "the stored blob-reference record is itself a complete record"
    );

    let mut inline = envelope.clone();
    inline.payload = Some(canonicalize_value(&payload));
    inline.payload_ref = None;
    inline.content_hash = inline.content_hash_of().expect("hash");
    let err = encode_record_line(&inline).expect_err("an oversized inline record is refused");
    assert_eq!(err.code, StoreErrorCode::RecordTooLarge);

    let mut tampered = blob.clone();
    tampered[0] ^= 0x20;
    let err = envelope
        .hydrate_from_blob(&tampered)
        .expect_err("changed blob bytes must be refused");
    assert_eq!(err.code, StoreErrorCode::PayloadDigestMismatch);
}

#[test]
fn session_id_grammar_rejects_traversal_and_reserved_names() {
    let longest = "a".repeat(MAX_SESSION_ID_LEN);
    assert_eq!(longest.len(), MAX_SESSION_ID_LEN);
    assert!(SessionId::parse(&longest).is_ok());
    assert!(SessionId::parse("a".repeat(MAX_SESSION_ID_LEN + 1)).is_err());
    assert!(SessionId::parse("abc.def-1_2").is_ok());
    assert!(SessionId::parse("A0").is_ok());

    let rejected = [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "../etc/passwd",
        ".hidden",
        "trailing.",
        "con",
        "CON",
        "con.json",
        "nul",
        "com1",
        "LPT9.log",
        "aux",
        "prn",
        "-lead",
        "_lead",
        "a b",
        "a:b",
        "세션",
        "a\u{0}b",
        "a\u{7f}b",
    ];
    for candidate in rejected {
        assert!(SessionId::parse(candidate).is_err(), "{candidate:?} must be rejected");
    }

    let err = SessionId::parse("..").expect_err("dot path");
    assert_eq!(err.code, StoreErrorCode::UnsafeSessionId);
    assert_eq!(err.category, StoreErrorCategory::InvalidRequest);
    assert!(!err.retryable);
}

#[cfg(unix)]
#[test]
fn session_paths_refuse_a_symlink_escape_and_accept_real_dirs() {
    use std::os::unix::fs::DirBuilderExt;
    let root = scratch("paths-root");
    let outside = scratch("paths-outside");
    let paths = SessionPaths::new(root.clone());

    let real = SessionId::parse("real-session").expect("id");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(root.join("real-session"))
        .expect("session dir");
    assert_eq!(
        paths.session_dir(&real).expect("session dir"),
        root.join("real-session")
    );
    assert_eq!(
        paths.events_log(&real).expect("log"),
        root.join("real-session").join("events.jsonl")
    );

    std::os::unix::fs::symlink(&outside, root.join("evil")).expect("symlink");
    let evil = SessionId::parse("evil").expect("id");
    let err = paths.session_dir(&evil).expect_err("symlink escape");
    assert_eq!(err.code, StoreErrorCode::UnsafePath);
    assert_eq!(err.category, StoreErrorCategory::InvalidRequest);

    fs::write(root.join("a-file"), b"x").expect("file");
    let a_file = SessionId::parse("a-file").expect("id");
    assert_eq!(
        paths.session_dir(&a_file).expect_err("file is not a dir").code,
        StoreErrorCode::UnsafePath
    );

    fs::DirBuilder::new()
        .mode(0o700)
        .create(root.join("real-session").join("blobs"))
        .expect("blobs dir");
    std::os::unix::fs::symlink(&outside, root.join("real-session").join("nested")).expect("symlink");
    let nested = SessionPaths::new(root.join("real-session"));
    let nested_id = SessionId::parse("nested").expect("id");
    assert_eq!(
        nested.session_dir(&nested_id).expect_err("nested symlink").code,
        StoreErrorCode::UnsafePath
    );

    let digest = sha256_hex(b"blob");
    assert_eq!(
        paths.blob_file(&real, &digest).expect("blob path"),
        root.join("real-session").join("blobs").join(format!("{digest}.json"))
    );
    assert_eq!(
        paths.blob_file(&real, "../escape").expect_err("bad name").code,
        StoreErrorCode::InvalidPayloadRef
    );
    assert!(paths.blob_file(&real, &digest.to_uppercase()).is_err());

    let fresh = SessionId::parse("later").expect("id");
    assert_eq!(paths.session_dir(&fresh).expect("not yet created"), root.join("later"));
}
