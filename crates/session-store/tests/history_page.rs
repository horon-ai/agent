//! Full-history pages cost the page, and never the session.
//!
//! Every page here is compared against the replay it replaces, so the index can
//! only make a page cheaper, never different.

use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::*;
use horon_agent_session_types::StoredMessage;
use horon_agent_time::Timestamp;
use serde_json::json;
use std::path::Path;

mod support;

const TEXT: &str = "page fixture message with a stable, repeated body";

fn created(id: &SessionId) -> SealedEvent {
    EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        None,
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::SessionCreated),
        json!({"metadata": SessionMetadata::default(), "branch_root": false}),
    )
    .seal()
    .unwrap()
}

fn message(id: &str, text: &str) -> StoredMessage {
    StoredMessage {
        original_input: None,
        arg_repairs: None,
        degradations: None,
        turn_start: false,
        id: id.to_owned(),
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: text.into(),
            cache_control: None,
        }],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    }
}

fn appended(parent: &SealedEvent, index: usize, text: &str) -> SealedEvent {
    EventDraft::new(
        parent.envelope().session_id.clone(),
        EventId::new_v4(),
        Some(parent.envelope().event_id.clone()),
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH + horon_agent_time::Duration::seconds(1),
        EventKind::new(KnownEventKind::MessageAppended),
        json!({"message": message(&format!("m{index}"), text)}),
    )
    .seal()
    .unwrap()
}

struct Seeded {
    paths: SessionPaths,
    id: SessionId,
    head: EventId,
}

fn seed(directory: &Path, name: &str, messages: usize) -> Seeded {
    let paths = SessionPaths::new(directory);
    let id = SessionId::parse(name).unwrap();
    let session = paths.session_dir(&id).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    horon_agent_platform::fs::set_dir_permissions_owner_only(&session).unwrap();
    let root = created(&id);
    let mut bytes = encode_record_line(root.envelope()).unwrap();
    let mut previous = root;
    for index in 0..messages {
        let next = appended(&previous, index, &format!("{TEXT} {index}"));
        bytes.extend(encode_record_line(next.envelope()).unwrap());
        previous = next;
    }
    let log = paths.events_log(&id).unwrap();
    std::fs::write(&log, &bytes).unwrap();
    horon_agent_platform::fs::set_file_permissions_owner_only(&log).unwrap();
    Seeded {
        paths,
        id,
        head: previous.envelope().event_id.clone(),
    }
}

fn replay_page(seeded: &Seeded, before: Option<&str>, limit: usize) -> Vec<StoredMessage> {
    let graph = EventGraph::open(&seeded.paths, &seeded.id).unwrap();
    let projection = graph.replay(Some(&seeded.head)).unwrap();
    let history: Vec<StoredMessage> = projection
        .messages()
        .iter()
        .map(|message| message.message.clone())
        .collect();
    let end = match before {
        Some(id) => history.iter().position(|message| message.id == id).unwrap(),
        None => history.len(),
    };
    history[end.saturating_sub(limit)..end].to_vec()
}

fn indexed_page(seeded: &Seeded, before: Option<&str>, limit: usize) -> Vec<StoredMessage> {
    let probe = ReadProbe::default();
    let pages = HistoryPages::open(&seeded.paths, &seeded.id, None, &probe).unwrap();
    let end = match before {
        Some(id) => pages.position_of_message(id).unwrap().unwrap(),
        None => pages.len(),
    };
    pages
        .page(end.saturating_sub(limit), end)
        .unwrap()
        .into_iter()
        .map(|message| message.message)
        .collect()
}

fn digest(messages: &[StoredMessage]) -> String {
    let mut bytes = Vec::new();
    for message in messages {
        bytes.extend(serde_json::to_vec(message).unwrap());
    }
    sha256_hex(&bytes)
}

#[test]
fn first_middle_and_last_page_match_full_replay_exactly() {
    let directory = support::temp_root("history-page-parity");
    let seeded = seed(&directory, "parity", 500);

    let first = indexed_page(&seeded, None, 20);
    assert_eq!(digest(&first), digest(&replay_page(&seeded, None, 20)));
    assert_eq!(first.first().unwrap().id, "m480");
    assert_eq!(first.last().unwrap().id, "m499");

    let middle_cursor = "m300";
    let middle = indexed_page(&seeded, Some(middle_cursor), 20);
    assert_eq!(digest(&middle), digest(&replay_page(&seeded, Some(middle_cursor), 20)));
    assert_eq!(middle.first().unwrap().id, "m280");
    assert_eq!(middle.last().unwrap().id, "m299");

    let last = indexed_page(&seeded, Some("m20"), 20);
    assert_eq!(digest(&last), digest(&replay_page(&seeded, Some("m20"), 20)));
    assert_eq!(last.first().unwrap().id, "m0");
    assert_eq!(last.last().unwrap().id, "m19");

    let index = seeded
        .paths
        .session_dir(&seeded.id)
        .unwrap()
        .join("history-page-index.bin");
    std::fs::remove_file(&index).unwrap();
    assert_eq!(digest(&indexed_page(&seeded, Some(middle_cursor), 20)), digest(&middle));

    std::fs::remove_dir_all(&directory).unwrap();
}
