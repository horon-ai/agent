//! Mnemopi provenance, promotion, and edit regression cases for the shared
//! `memory_mnemopi_hindsight` integration target.

use horon_agent_base::config::{MnemopiConfig, MnemopiLlmMode, MnemopiScoping};
use horon_agent_base::memory_backends::{MemoryEditRequest, ProjectIdentity, RetainItem, mnemopi};

use super::EnvHomeGuard;

#[path = "mnemopi_cases/storage_compat.rs"]
mod storage_compat;

fn mnemopi_test_config() -> MnemopiConfig {
    MnemopiConfig {
        scoping: MnemopiScoping::PerProject,
        no_embeddings: true,
        llm_mode: MnemopiLlmMode::None,
        ..Default::default()
    }
}

fn mnemopi_project_banks() -> (tempfile::TempDir, mnemopi::schema::ResolvedMnemopiBanks, MnemopiConfig) {
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let config = mnemopi_test_config();
    let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config).unwrap();
    (project, banks, config)
}

async fn retain_and_promote(
    banks: &mnemopi::schema::ResolvedMnemopiBanks,
    config: &MnemopiConfig,
    content: &str,
) -> (String, String) {
    let ids = mnemopi::store::retain_items(
        banks,
        config,
        "sess-provenance",
        &[RetainItem {
            content: content.to_string(),
            context: None,
            tags: vec!["decision".to_string()],
            scope: None,
            veracity: Some("stated".to_string()),
        }],
        1,
    )
    .await
    .unwrap();
    let working_id = ids[0].clone();
    mnemopi::consolidate::run_sleep_consolidation(banks, config)
        .await
        .unwrap();
    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    let episode_id: String = conn
        .query_row(
            "SELECT id FROM episodic_memory WHERE source_working_id = ?1",
            rusqlite::params![working_id],
            |row| row.get(0),
        )
        .expect("promotion must record the working row it came from");
    (working_id, episode_id)
}

fn insert_episode_fact(banks: &mnemopi::schema::ResolvedMnemopiBanks, episode_id: &str) {
    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    conn.execute(
        "INSERT INTO facts (id, bank, subject, predicate, object, content, veracity, source_episode_id, created_at) \
         VALUES ('fact_ship_friday', ?1, 'release', 'ships', 'Friday', 'Release ships on Friday', 'inferred', ?2, '2026-12-10T00:00:00Z')",
        rusqlite::params![banks.project_bank_name, episode_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO triples (id, bank, subject, predicate, object, weight, source_id, created_at) \
         VALUES ('tr_ship_friday', ?1, 'release', 'ships', 'Friday', 1.0, ?2, '2026-12-10T00:00:00Z')",
        rusqlite::params![banks.project_bank_name, episode_id],
    )
    .unwrap();
}

#[tokio::test]
async fn mnemopi_forgetting_source_removes_promoted_copy_and_derived_facts() {
    let _home = EnvHomeGuard::new();
    let (_project, banks, config) = mnemopi_project_banks();
    let (working_id, episode_id) =
        retain_and_promote(&banks, &config, "Release decision: ship the agent release on Friday").await;
    insert_episode_fact(&banks, &episode_id);

    let before = mnemopi::recall::recall(&banks, &config, "sess-provenance", "release Friday", None)
        .await
        .unwrap();
    assert!(
        before.iter().any(|hit| hit.id == episode_id),
        "episode must be recalled: {before:?}"
    );
    assert!(
        before.iter().any(|hit| hit.id == "fact_ship_friday"),
        "derived fact must be recalled: {before:?}"
    );

    let outcome = mnemopi::store::edit_memory(
        &banks,
        &config,
        "sess-provenance",
        MemoryEditRequest {
            id: &working_id,
            op: "forget",
            content: None,
            tags: None,
            veracity: None,
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.status, "ok");

    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    let episodes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM episodic_memory WHERE source_working_id = ?1",
            rusqlite::params![working_id],
            |row| row.get(0),
        )
        .unwrap();
    let facts: i64 = conn
        .query_row("SELECT COUNT(*) FROM facts WHERE id = 'fact_ship_friday'", [], |row| {
            row.get(0)
        })
        .unwrap();
    let triples: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM triples WHERE source_id = ?1",
            rusqlite::params![episode_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        (episodes, facts, triples),
        (0, 0, 0),
        "forgetting the source must remove its promoted copy, derived facts, and graph links"
    );

    let after = mnemopi::recall::recall(&banks, &config, "sess-provenance", "release Friday", None)
        .await
        .unwrap();
    assert!(after.is_empty(), "forgotten memory must not be recalled: {after:?}");
}

#[tokio::test]
async fn mnemopi_updating_source_propagates_to_promoted_copy_and_drops_ungrounded_facts() {
    let _home = EnvHomeGuard::new();
    let (_project, banks, config) = mnemopi_project_banks();
    let (working_id, episode_id) =
        retain_and_promote(&banks, &config, "Release decision: ship the agent release on Friday").await;
    insert_episode_fact(&banks, &episode_id);

    let outcome = mnemopi::store::edit_memory(
        &banks,
        &config,
        "sess-provenance",
        MemoryEditRequest {
            id: &working_id,
            op: "update",
            content: Some("Release decision: ship the agent release on Monday"),
            tags: None,
            veracity: None,
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.status, "ok");

    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    let episode_content: String = conn
        .query_row(
            "SELECT content FROM episodic_memory WHERE id = ?1",
            rusqlite::params![episode_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(episode_content, "Release decision: ship the agent release on Monday");
    let stale_facts: i64 = conn
        .query_row("SELECT COUNT(*) FROM facts WHERE id = 'fact_ship_friday'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        stale_facts, 0,
        "facts extracted from the old text must not survive the edit"
    );

    let hits = mnemopi::recall::recall(&banks, &config, "sess-provenance", "Monday", None)
        .await
        .unwrap();
    assert!(
        hits.iter()
            .any(|hit| hit.id == episode_id && hit.content.contains("Monday")),
        "the promoted copy must reflect the edit: {hits:?}"
    );
}

#[tokio::test]
async fn mnemopi_invalidating_source_hides_promoted_copy_and_derived_facts() {
    let _home = EnvHomeGuard::new();
    let (_project, banks, config) = mnemopi_project_banks();
    let (working_id, episode_id) =
        retain_and_promote(&banks, &config, "Release decision: ship the agent release on Friday").await;
    insert_episode_fact(&banks, &episode_id);

    let outcome = mnemopi::store::edit_memory(
        &banks,
        &config,
        "sess-provenance",
        MemoryEditRequest {
            id: &working_id,
            op: "invalidate",
            content: None,
            tags: None,
            veracity: None,
            reason: Some("superseded"),
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.status, "ok");

    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    let invalidated: Option<String> = conn
        .query_row(
            "SELECT invalidated_at FROM episodic_memory WHERE id = ?1",
            rusqlite::params![episode_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        invalidated.is_some(),
        "the promoted copy must be invalidated with its source"
    );
    let fact_invalidated: Option<String> = conn
        .query_row(
            "SELECT invalidated_at FROM facts WHERE id = 'fact_ship_friday'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        fact_invalidated.is_some(),
        "facts grounded only in an invalidated source must be invalidated with it"
    );

    let hits = mnemopi::recall::recall(&banks, &config, "sess-provenance", "release Friday", None)
        .await
        .unwrap();
    assert!(hits.is_empty(), "invalidated memory must not be recalled: {hits:?}");
}

#[tokio::test]
async fn mnemopi_fact_entries_can_be_corrected_invalidated_and_forgotten() {
    let _home = EnvHomeGuard::new();
    let (_project, banks, config) = mnemopi_project_banks();
    let (_working_id, episode_id) =
        retain_and_promote(&banks, &config, "Release decision: ship the agent release on Friday").await;
    insert_episode_fact(&banks, &episode_id);

    let updated = mnemopi::store::edit_memory(
        &banks,
        &config,
        "sess-provenance",
        MemoryEditRequest {
            id: "fact_ship_friday",
            op: "update",
            content: Some("Release ships on Monday"),
            tags: None,
            veracity: Some("stated"),
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.status, "ok");

    let hits = mnemopi::recall::recall(&banks, &config, "sess-provenance", "Monday", None)
        .await
        .unwrap();
    let fact_hit = hits
        .iter()
        .find(|hit| hit.id == "fact_ship_friday")
        .expect("a corrected fact must stay searchable under the new text");
    assert!(fact_hit.content.contains("Monday"));
    assert_eq!(fact_hit.veracity.as_deref(), Some("stated"));

    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    let twin_triples: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM triples WHERE subject = 'release' AND predicate = 'ships' AND object = 'Friday'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(twin_triples, 0, "the edge extracted from the old text must be removed");

    let invalidated = mnemopi::store::edit_memory(
        &banks,
        &config,
        "sess-provenance",
        MemoryEditRequest {
            id: "fact_ship_friday",
            op: "invalidate",
            content: None,
            tags: None,
            veracity: None,
            reason: Some("wrong inference"),
        },
    )
    .await
    .unwrap();
    assert_eq!(invalidated.status, "ok");
    let hidden = mnemopi::recall::recall(&banks, &config, "sess-provenance", "Monday", None)
        .await
        .unwrap();
    assert!(
        hidden.iter().all(|hit| hit.id != "fact_ship_friday"),
        "an invalidated fact must not be recalled: {hidden:?}"
    );

    let forgotten = mnemopi::store::edit_memory(
        &banks,
        &config,
        "sess-provenance",
        MemoryEditRequest {
            id: "fact_ship_friday",
            op: "forget",
            content: None,
            tags: None,
            veracity: None,
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(forgotten.status, "ok");
    let remaining: i64 = conn
        .query_row("SELECT COUNT(*) FROM facts WHERE id = 'fact_ship_friday'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(remaining, 0, "forgetting a fact must delete the row");
}

#[test]
fn mnemopi_fact_attribution_links_only_an_identified_episode() {
    use mnemopi::consolidate::{PromotedEpisode, resolve_fact_episode};
    let episodes = vec![
        PromotedEpisode {
            id: "ep_one".to_string(),
            content: "The release ships on Friday.".to_string(),
            tags: vec![],
        },
        PromotedEpisode {
            id: "ep_two".to_string(),
            content: "The release ships on Monday. The dashboard uses SQLite.".to_string(),
            tags: vec![],
        },
    ];
    assert_eq!(
        resolve_fact_episode(Some("ep_two"), "dashboard", "uses", "SQLite", &episodes),
        Some("ep_two"),
        "an episode claimed for the batch wins"
    );
    assert_eq!(
        resolve_fact_episode(Some("ep_missing"), "dashboard", "uses", "SQLite", &episodes),
        Some("ep_two"),
        "an unknown claim falls back to unique content evidence"
    );
    assert_eq!(
        resolve_fact_episode(None, "release", "ships", "on", &episodes),
        None,
        "a fact stated in two episodes must not be pinned to the first one"
    );
    assert_eq!(
        resolve_fact_episode(None, "unrelated", "claim", "here", &episodes),
        None,
        "an ungrounded fact keeps no source"
    );
}
