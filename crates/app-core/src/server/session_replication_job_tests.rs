use super::*;

fn capture(session: &mut Session, home: &Home) -> SessionEventJob {
    let id = store::SessionId::parse(&session.id).unwrap();
    let graph = store::EventGraph::open(&home.paths(), &id).unwrap();
    let covered = graph.replay(None).unwrap().messages()[0].event_id.clone();
    session
        .capture_event_job(covered.as_str(), &store::sha256_hex(b"settings"))
        .unwrap()
}
fn summary() -> store::CompactedPayload {
    store::CompactedPayload {
        summary_text: "original work".into(),
        source_head_id: None,
        covered_through_event_id: store::EventId::new_v4(),
        source_prefix_digest: String::new(),
        first_kept_event_id: None,
        prior_compaction_id: None,
        provider: "openai".into(),
        model: "local-model".into(),
        route: "openai-api".into(),
        settings_digest: String::new(),
        generation: 0,
        input_tokens: None,
        output_tokens: None,
        outcome: store::CompactionOutcome::Summary,
        native_window: vec![],
        restoration: None,
    }
}

#[test]
fn session_replication_branch_model_revision_rewind_and_clear_reject_captured_jobs() {
    for mutation in ["model", "revision", "branch", "rewind", "clear", "settings"] {
        // Given a real durable prefix and an independently captured job.
        let home = Home::new();
        let mut session = seed(&format!("replica_job_{mutation}"));
        let first_head = session.selected_event_head().unwrap();
        session.add_message(Role::User, text("latest intent"));
        session.save().unwrap();
        let job = capture(&mut session, &home);
        let mut settings = job.settings_digest.clone();
        // When one actual invalidation path changes the captured context.
        match mutation {
            "model" => {
                session.model = Some("changed-local-model".into());
                session.save().unwrap();
            }
            "revision" => {
                let mut message = session.active_context()[0].clone();
                message.content = text("revised original");
                session.revise_message(message).unwrap();
                session.save().unwrap();
            }
            "branch" => session.select_event_head(&first_head).unwrap(),
            "rewind" => {
                session.rewind_to_rendered_message(1).unwrap();
            }
            "clear" => session.clear_event_branch().unwrap(),
            "settings" => settings = store::sha256_hex(b"changed settings"),
            _ => unreachable!(),
        }
        let before = std::fs::read(session.event_log_path().unwrap()).unwrap();
        let result = session.apply_event_job(&job, summary(), &settings);
        // Then stale application appends neither a compaction nor metadata.
        assert_eq!(
            error_code(&result.unwrap_err()),
            store::StoreErrorCode::SourceConflict,
            "{mutation}"
        );
        assert_eq!(
            std::fs::read(session.event_log_path().unwrap()).unwrap(),
            before,
            "{mutation}"
        );
    }
}
