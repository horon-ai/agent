use super::*;

const CREATED: &str = "00000000-0000-4000-8000-000000000001";
const MESSAGE: &str = "00000000-0000-4000-8000-000000000002";
const REVISION: &str = "00000000-0000-4000-8000-000000000003";
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER_HASH: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn id(text: &str) -> EventId {
    EventId::parse(text).expect("an id")
}

/// A session, one message with an external body and the revision that replaced it.
fn revised_message() -> Index {
    let blob = PayloadRef {
        sha256: OTHER_HASH.to_owned(),
        size: 9,
        encoding: PayloadEncoding::CanonicalJson,
    };
    let mut index = Index::default();
    index.insert((&id(CREATED), HASH), 100, false, None).expect("a row");
    index
        .insert((&id(MESSAGE), OTHER_HASH), 50, true, Some(&blob))
        .expect("a row");
    index.insert((&id(REVISION), HASH), 70, false, None).expect("a row");
    index
        .activate(&id(MESSAGE), 0, &id(REVISION))
        .expect("both rows are there");
    index
}

#[test]
fn the_file_spells_out_what_rows_hold_as_values() {
    let bytes = revised_message().bytes(0).expect("the file");
    let rows: Vec<String> = bytes
        .split_inclusive(|byte| *byte == b'\n')
        .map(|line| {
            let line = std::str::from_utf8(line).expect("text");
            let (_digest, value) = line.split_once("\"value\":").expect("a checked row");
            value.to_owned()
        })
        .collect();
    let blob = format!(r#"{{"sha256":"{OTHER_HASH}","size":9,"encoding":"canonical-json"}}"#);
    let source = format!(r#"{{"id":"{REVISION}","hash":"{HASH}","offset":150,"length":70,"blob":null}}"#);
    assert_eq!(
        rows,
        [
            format!(
                r#"{{"id":"{CREATED}","hash":"{HASH}","offset":0,"length":100,"ordinal":0,"sparse":true,"message":false,"blob":null,"active":null}}}}{}"#,
                '\n'
            ),
            format!(
                r#"{{"id":"{MESSAGE}","hash":"{OTHER_HASH}","offset":100,"length":50,"ordinal":1,"sparse":false,"message":true,"blob":{blob},"active":{{"order":0,"source":{source},"revised":true}}}}}}{}"#,
                '\n'
            ),
            format!(
                r#"{{"id":"{REVISION}","hash":"{HASH}","offset":150,"length":70,"ordinal":2,"sparse":false,"message":false,"blob":null,"active":null}}}}{}"#,
                '\n'
            ),
        ]
    );

    let read = Index::parse(&bytes).expect("the file reads back");
    assert_eq!(read.bytes(0).expect("the file again"), bytes);
    let active = read.active(1).expect("one active message");
    assert_eq!(active[0].row.event_id(), id(MESSAGE));
    assert_eq!(active[0].source.event_id(), id(REVISION));
    assert!(active[0].revised);
}

#[test]
fn a_file_that_misnames_the_source_of_a_message_is_refused() {
    let reference = |hash: &str| RecordRef {
        id: id(MESSAGE),
        hash: hash.to_owned(),
        offset: 0,
        length: 50,
        blob: None,
    };
    let file = |source: &str, revised| {
        let RecordRef {
            id,
            hash,
            offset,
            length,
            blob,
        } = reference(HASH);
        let mut line = encode(&Row {
            id,
            hash,
            offset,
            length,
            ordinal: 0,
            sparse: true,
            message: true,
            blob,
            active: Some(ActiveRow {
                order: 0,
                source: reference(source),
                revised,
            }),
        })
        .expect("a row");
        line.push(b'\n');
        line
    };
    assert!(Index::parse(&file(HASH, false)).is_ok());
    assert!(Index::parse(&file(OTHER_HASH, false)).is_err());
    assert!(Index::parse(&file(HASH, true)).is_err());
}

#[test]
fn an_identity_in_another_spelling_stays_as_the_log_spelled_it() {
    let spelled = EventId::spelled(CREATED.replace('-', ""));
    let mut index = Index::default();
    index.insert((&spelled, HASH), 100, false, None).expect("a row");
    assert_eq!(index.get(&spelled).expect("the row").event_id(), spelled);
    assert!(!index.contains(&id(CREATED)));
}

#[test]
fn lookup_stays_consistent_after_growing_past_small_index() {
    let mut index = Index::default();
    let ids: Vec<EventId> = (1..=40)
        .map(|n| id(&format!("00000000-0000-4000-8000-{n:012}")))
        .collect();
    for event_id in &ids {
        index.insert((event_id, HASH), 64, true, None).expect("a row");
    }
    for pos in [0usize, 31, 32, 39] {
        let found = index.find(&ids[pos]).expect("row must remain findable");
        assert_eq!(found.event_id(), ids[pos]);
        assert_eq!(found.reference().offset, (pos as u64) * 64);
    }
    let absent = id("00000000-0000-4000-8000-000000000099");
    assert!(!index.contains(&absent));
    assert!(index.find(&absent).is_none());
}
