//! Real-process session lifecycle: original log -> API -> restart -> replica.
//!
//! Every leg crosses a spawned `horon-agent serve` daemon and a spawned
//! `api-bridge` over real Unix sockets in two separate HOMEs, and the durable
//! projection is read from the store files rather than from memory.
#![cfg(unix)]
#![allow(clippy::await_holding_lock)]

#[path = "support/lifecycle.rs"]
mod lifecycle;

use horon_agent_sdk::{ApiEvent, HoronAgentClient};
use lifecycle::*;
use std::path::Path;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(180);

fn run_turn(client: &HoronAgentClient, session_id: &str, text: &str) -> String {
    let stream = client.events(Some(session_id));
    client
        .send_message(session_id, text, Vec::new(), None)
        .expect("send_message");
    let end = Instant::now() + WAIT;
    let mut streamed = String::new();
    while let Some(remaining) = end.checked_duration_since(Instant::now()) {
        let Some(event) = stream.next_timeout(remaining) else {
            panic!("turn for {text:?} never finished");
        };
        match event {
            ApiEvent::TextDelta { text, .. } => streamed.push_str(&text),
            ApiEvent::TurnDone { .. } => return streamed,
            ApiEvent::Error { message, .. } => panic!("turn for {text:?} failed: {message}"),
            _ => {}
        }
    }
    panic!("turn for {text:?} exceeded {WAIT:?}");
}

fn milestone(step: &str) {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(Instant::now);
    eprintln!("T17_STEP {} at {}ms", step, start.elapsed().as_millis());
}

fn context_messages(client: &HoronAgentClient, session_id: &str, count: usize, label: &str) {
    for index in 0..count {
        let body = format!("{label} {index}: {}", "lorem ipsum dolor sit amet ".repeat(60));
        client
            .send_context_message(session_id, &body)
            .expect("send_context_message");
    }
}

fn create_session(client: &HoronAgentClient, root: &Path) -> String {
    client
        .create_session(Some(root.display().to_string()))
        .expect("create_session")
        .session_id
}

#[test]
fn original_survives_api_restart_and_replica_roundtrip() {
    let mut fx = Lifecycle::start("happy");
    let a = fx.a.client();
    let b = fx.b.client();
    assert!(a.supports("session_event_store_v1"));
    assert!(a.supports("session_replication_v1"));
    assert!(a.supports("session_history_cursor_v1"));

    let session = create_session(&a, &fx.root);
    milestone("created");
    assert_eq!(run_turn(&a, &session, "plain lifecycle message"), PLAIN_TEXT);
    milestone("plain turn");
    assert_eq!(
        run_turn(&a, &session, TOOL_PROMPT),
        TOOL_FINAL_TEXT,
        "the scripted tool turn completes with the post-tool reply"
    );
    assert!(
        fx.provider.requests().iter().any(|body| body.contains(TOOL_COMMAND)),
        "the tool result is replayed to the provider"
    );
    context_messages(&a, &session, 10, "pre-rewind context");
    milestone("pre-rewind context pushed");

    let heads = a.list_session_heads(&session).expect("heads").heads;
    assert_eq!(heads.len(), 1, "no divergence before the rewind");
    let full = store_projection(&fx.a.paths(), &session, Some(&heads[0]));
    assert!(
        full.messages.iter().any(|row| row.text.contains(TOOL_FINAL_TEXT)),
        "the tool turn is in the originals"
    );
    let rendered = a.get_history(&session).expect("history").len();
    assert!(rendered >= 4, "the transcript has rewind targets");
    let events_before_rewind = event_ids(&fx.a.paths(), &session);

    a.rewind(&session, rendered / 2)
        .expect("rewind to the middle transcript entry");
    milestone("rewound");
    let rendered_after = a.get_history(&session).expect("history after rewind").len();
    assert!(
        rendered_after < rendered,
        "the rewind shortens the visible transcript: {rendered_after} of {rendered}"
    );
    assert!(
        contains_all(&events_before_rewind, &event_ids(&fx.a.paths(), &session)),
        "the rewind deletes no original"
    );
    // A rewind appends nothing: it records a host-local selection over the
    // existing graph (`event_store::select` in `crates/base/src/session`), so
    // the log keeps its one tip until the next turn appends to the selection.
    // The second head is created by that append, not by the rewind.
    let after_rewind = branches(&fx.a.paths(), &session);
    assert_eq!(
        after_rewind.len(),
        1,
        "a rewind writes no event, so the log keeps its single tip: {after_rewind:?}"
    );
    let abandoned = after_rewind
        .iter()
        .find(|(_, view)| view.messages == full.messages)
        .unwrap_or_else(|| panic!("the abandoned tip still renders every original: {after_rewind:?}"));
    let selected_head = a
        .list_session_heads(&session)
        .expect("heads after the rewind")
        .selected_head
        .expect("a rewind leaves an explicit selection");
    let selected = store_projection(&fx.a.paths(), &session, Some(&selected_head));
    assert!(
        selected.messages.len() < full.messages.len(),
        "the selection renders the rewound prefix: {} of {}",
        selected.messages.len(),
        full.messages.len()
    );
    assert!(
        full.messages.starts_with(&selected.messages),
        "the selected branch is the preserved prefix of the abandoned branch"
    );

    assert_eq!(run_turn(&a, &session, "turn on the rewound branch"), PLAIN_TEXT);
    milestone("branch turn");
    context_messages(&a, &session, 10, "post-rewind context");
    milestone("post-rewind context pushed");
    let after_append = branches(&fx.a.paths(), &session);
    assert_eq!(
        after_append.len(),
        2,
        "appending to the rewound branch does not overwrite the abandoned one: {after_append:?}"
    );
    let abandoned_after = after_append
        .iter()
        .find(|(head, view)| head == &abandoned.0 && view.messages == full.messages)
        .unwrap_or_else(|| panic!("the abandoned branch is unchanged: {after_append:?}"));
    let branch_after = after_append
        .iter()
        .find(|(head, _)| head != &abandoned_after.0)
        .expect("the rewound branch head");
    assert!(
        branch_after.1.messages.starts_with(&selected.messages),
        "the rewound branch keeps its prefix and gains the new turn"
    );
    assert!(
        branch_after.1.messages.len() > selected.messages.len(),
        "the new turn is appended to the rewound branch"
    );

    a.rename_session(&session, Some("lifecycle title".to_string()))
        .expect("rename");
    a.archive_session(&session).expect("archive");
    let fork = a.fork_session(&session).expect("fork").session_id;
    milestone("renamed, archived, forked");

    a.compact(&session).expect("compact accepted");
    milestone("compact accepted");
    let summary =
        wait_for_compaction(&fx.a.paths(), &session, WAIT).unwrap_or_else(|error| panic!("{error}\n{}", fx.a.logs()));
    milestone("compaction durable");
    assert!(
        summary.contains(SUMMARY_GOAL),
        "the scripted summary is persisted: {summary}"
    );
    assert_eq!(run_turn(&a, &session, "turn reading the compacted context"), PLAIN_TEXT);
    milestone("post-compaction turn");
    let request = fx
        .provider
        .wait_for_request("Previous Conversation Summary", WAIT)
        .expect("the compacted summary reaches the provider");
    assert!(
        request.contains(SUMMARY_GOAL),
        "the provider request carries the scripted summary text"
    );

    let before_compaction_records = branches(&fx.a.paths(), &session);
    let compacted = before_compaction_records
        .iter()
        .find(|(_, view)| view.compaction.is_some())
        .unwrap_or_else(|| panic!("a branch carries the Compacted record: {before_compaction_records:?}"));
    assert!(
        compacted.1.messages.starts_with(&branch_after.1.messages),
        "compaction keeps every original message before the new turn"
    );
    assert_eq!(
        compacted.1.messages.len(),
        branch_after.1.messages.len() + 2,
        "only the post-compaction turn is appended"
    );
    assert_eq!(compacted.1.title.as_deref(), Some("lifecycle title"));
    assert_eq!(
        before_compaction_records.len(),
        2,
        "both branches survive the compaction"
    );

    let page = export_all(&a, &session);
    let fork_page = export_all(&a, &fork);
    let kinds = page_kinds(&page);
    assert!(
        kinds.iter().any(|kind| kind == "compacted"),
        "the exported originals carry the Compacted record: {kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| kind == "metadata_changed"),
        "the rename is a MetadataChanged record: {kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| kind == "archive_changed"),
        "the SDK archive is a durable ArchiveChanged record: {kinds:?}"
    );
    assert_eq!(page.heads.len(), 2, "the export fixes both retained heads");
    import_all(&b, &a, &page);
    import_all(&b, &a, &fork_page);
    milestone("imported");

    let source_before_restart = branches(&fx.a.paths(), &session);
    fx.a.restart();
    fx.b.restart();
    milestone("restarted");
    let b = fx.b.client();

    let source = branches(&fx.a.paths(), &session);
    assert_eq!(
        source, source_before_restart,
        "the restart does not change the originals"
    );
    let replica = branches(&fx.b.paths(), &session);
    assert_eq!(
        replica, source,
        "every retained head renders the same projection on the replica"
    );
    assert_eq!(
        page_pairs(&export_all(&b, &session)),
        page_pairs(&page),
        "canonical bytes survive the roundtrip unchanged"
    );

    let fork_replica = store_projection(&fx.b.paths(), &fork, None);
    let fork_source = store_projection(&fx.a.paths(), &fork, None);
    assert_eq!(fork_replica.messages, fork_source.messages);
    assert_eq!(
        fork_replica.title, fork_source.title,
        "the fork keeps the parent's title"
    );

    assert!(
        compacted.1.archived,
        "the archived branch keeps its record through compaction and the restart"
    );
    assert_eq!(
        source.iter().filter(|(_, view)| view.archived).count(),
        1,
        "exactly one retained head carries the ArchiveChanged record: {source:?}"
    );
    assert_eq!(
        replica.iter().filter(|(_, view)| view.archived).count(),
        1,
        "the replica projects the archived branch from the replicated record: {replica:?}"
    );
    for (label, home) in [("source", &fx.a.home), ("replica", &fx.b.home)] {
        let hint = std::fs::read_to_string(home.join("sdk-archive.json")).unwrap_or_default();
        assert!(
            !hint.contains(&session),
            "{label}: a canonical session records visibility in its event log, not the host-local hint file: {hint}"
        );
    }

    let replica_full = replica
        .iter()
        .find(|(_, view)| view.messages.iter().any(|row| row.text.contains(TOOL_FINAL_TEXT)))
        .expect("the replica holds the branch with the tool turn")
        .0
        .clone();
    let refused = fx.b.client().attach_session(&session);
    assert!(
        refused.is_err(),
        "a session with two retained heads refuses execution until one is selected"
    );
    let page = b
        .get_history_page(&session, Some(&replica_full), None, Some(200))
        .expect("the replica serves the read-only page path");
    assert!(
        page.messages.iter().any(|row| row.content.contains(TOOL_FINAL_TEXT)),
        "the replica renders the tool turn's assistant reply from the imported originals"
    );
    assert!(!page.messages.is_empty(), "the replica serves the branch it imported");
}

#[test]
fn child_exit_before_and_after_ack_loses_no_original() {
    let mut fx = Lifecycle::start("ack");
    let a = fx.a.client();
    let session = create_session(&a, &fx.root);

    let acked = "message acknowledged before the crash";
    assert_eq!(run_turn(&a, &session, "acked turn"), PLAIN_TEXT);
    a.send_context_message(&session, acked).expect("context ack");
    let durable = event_ids(&fx.a.paths(), &session);
    let acked_view = store_projection(&fx.a.paths(), &session, None).messages;
    drop(a);

    fx.a.kill_hard();
    assert_eq!(
        parsable_log_lines(&fx.a.paths(), &session),
        raw_log_lines(&fx.a.paths(), &session).len(),
        "a hard kill after the acknowledgement leaves only complete records"
    );
    fx.a.restart();
    assert!(
        contains_all(&durable, &event_ids(&fx.a.paths(), &session)),
        "an acknowledged message is durable across the crash"
    );
    assert_eq!(
        store_projection(&fx.a.paths(), &session, None).messages,
        acked_view,
        "the acknowledged projection survives the crash"
    );

    let a = fx.a.client();
    a.attach_session(&session).expect("reattach after the restart");
    fx.provider.hold_turn();
    let stream = a.events(Some(&session));
    a.send_message(&session, HOLD_TURN_PROMPT, Vec::new(), None)
        .expect("send held turn");
    fx.provider
        .wait_for_request(HOLD_TURN_PROMPT, WAIT)
        .unwrap_or_else(|error| panic!("{error}\n{}", fx.a.logs()));
    let before_kill = event_ids(&fx.a.paths(), &session);
    let in_flight = store_projection(&fx.a.paths(), &session, None).messages;

    fx.a.kill_hard();
    drop(stream);
    fx.provider.release_turn();

    assert_eq!(
        parsable_log_lines(&fx.a.paths(), &session),
        raw_log_lines(&fx.a.paths(), &session).len(),
        "killing the daemon mid-turn leaves no partial record"
    );
    fx.a.restart();
    assert!(
        contains_all(&before_kill, &event_ids(&fx.a.paths(), &session)),
        "no acknowledged event is lost: {} before, {} after",
        before_kill.len(),
        event_ids(&fx.a.paths(), &session).len()
    );
    let recovered = store_projection(&fx.a.paths(), &session, None).messages;
    assert!(
        recovered.starts_with(&in_flight),
        "the crash leaves every already-recorded original in place, in order"
    );
    let extra: Vec<&StoredMessage> = recovered[in_flight.len()..].iter().collect();
    for row in &extra {
        assert!(
            row.text.contains(PLAIN_TEXT),
            "the only rows added after the crash are complete scripted replies, never a torn record: {row:?}"
        );
    }
    assert!(
        extra.len() <= 1,
        "the interrupted turn is recorded at most once: {}",
        extra.len()
    );

    let a = fx.a.client();
    a.attach_session(&session).expect("reattach after the crash");
    let page = export_all(&a, &session);
    assert!(
        page.events.len() >= recovered.len(),
        "the recovered session still exports every event"
    );
    assert_eq!(
        run_turn(&a, &session, "turn after the recovery"),
        PLAIN_TEXT,
        "the recovered daemon accepts a new turn"
    );
}
