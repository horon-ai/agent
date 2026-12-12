//! Compatibility verification for Local memory reading session originals in the
//! canonical event-log layout and the preserved legacy snapshot layout, and
//! migration between them. Verification only; the on-disk formats are the
//! stored-session compatibility contract, not a new internal path.

use super::{
    BUILD_LOCK_ASSISTANT, BUILD_LOCK_USER, EnvHomeGuard, LocalMemoriesConfig, ProjectIdentity, ScriptedProvider, local,
    phase2_text, stage1_text, write_canonical_session,
};
use horon_agent_session_store::{SessionId, SessionPaths, legacy::LegacySource};
use serde_json::json;
use std::path::Path;

fn write_legacy_session(home: &Path, project: &Path, id: &str, user: &str, assistant: &str) {
    let sessions_dir = home.join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(
        sessions_dir.join(format!("{id}.json")),
        serde_json::to_string_pretty(&json!({
            "id": id,
            "working_dir": project.to_string_lossy(),
            "messages": [
                {
                    "id": format!("{id}_m1"),
                    "role": "user",
                    "content": [{ "type": "text", "text": user }]
                },
                {
                    "id": format!("{id}_m2"),
                    "role": "assistant",
                    "content": [{ "type": "text", "text": assistant }]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
}

fn migrate_legacy_session(home: &Path, id: &str) {
    let home = home.canonicalize().expect("temp home canonicalizes");
    let source =
        LegacySource::new(&home, SessionId::parse(id).expect("fixture id is valid")).expect("legacy source binds");
    let paths = SessionPaths::new(home.join("sessions"));
    source.migrate_for_runtime(&paths).expect("legacy session migrates");
}

#[tokio::test]
async fn local_pipeline_summarizes_canonical_and_legacy_sessions_for_the_project() {
    let home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let other_project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    // Current writer: sessions/<id>/events.jsonl.
    write_canonical_session(
        project.path(),
        "local_canonical_1",
        BUILD_LOCK_USER,
        BUILD_LOCK_ASSISTANT,
    );
    // A migrated session keeps its legacy snapshot beside the canonical log; discovery
    // reports one source (canonical) and loads it through the receipt-backed path.
    write_legacy_session(
        home.path(),
        project.path(),
        "local_legacy_migrated",
        BUILD_LOCK_USER,
        BUILD_LOCK_ASSISTANT,
    );
    migrate_legacy_session(home.path(), "local_legacy_migrated");
    // A session that only has the legacy layout is still readable.
    write_legacy_session(
        home.path(),
        project.path(),
        "local_legacy_only",
        BUILD_LOCK_USER,
        BUILD_LOCK_ASSISTANT,
    );
    // A session from another project must stay out of this project's memory.
    write_canonical_session(
        other_project.path(),
        "local_other_project_1",
        BUILD_LOCK_USER,
        BUILD_LOCK_ASSISTANT,
    );

    let provider = ScriptedProvider::with_texts(vec![stage1_text(), stage1_text(), stage1_text(), phase2_text()]);
    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        ..Default::default()
    };
    let outcome = local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&provider),
        },
    )
    .await
    .expect("local pipeline runs");
    assert_eq!(
        outcome.stage1_processed, 3,
        "canonical, migrated, and legacy-only sessions"
    );
    assert!(outcome.phase2_ran);

    let conn = local::storage::open_coordinator_db(&db_path).unwrap();
    let outputs = local::storage::list_stage1_outputs(&conn, &identity.bank_slug, 10).unwrap();
    let ids: Vec<&str> = outputs.iter().map(|output| output.thread_id.as_str()).collect();
    assert!(ids.contains(&"local_canonical_1"), "{ids:?}");
    assert!(ids.contains(&"local_legacy_migrated"), "{ids:?}");
    assert!(ids.contains(&"local_legacy_only"), "{ids:?}");
    assert!(!ids.contains(&"local_other_project_1"), "{ids:?}");
    assert_eq!(
        outputs.len(),
        3,
        "the migrated session is summarized once even though both layouts remain"
    );

    let memory = std::fs::read_to_string(project_dir.join("MEMORY.md")).unwrap();
    assert!(memory.contains("build-lock"), "{memory}");
}
