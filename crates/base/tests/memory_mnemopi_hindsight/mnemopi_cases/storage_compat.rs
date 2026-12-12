//! Compatibility verification for a Mnemopi database written before provenance
//! columns existed: the migration restores a source link only when it is
//! unambiguous, and records its version. Verification only; no product path
//! lives here, and the old rows belong to existing user data.

use super::{EnvHomeGuard, mnemopi_project_banks};
use horon_agent_base::memory_backends::mnemopi;

#[tokio::test]
async fn mnemopi_legacy_provenance_is_recovered_only_when_unambiguous() {
    let _home = EnvHomeGuard::new();
    let (_project, banks, _config) = mnemopi_project_banks();
    let bank = banks.project_bank_name.clone();
    let path = &banks.project_db_path;
    {
        let conn = mnemopi::schema::open_beam_db(path).unwrap();
        let working = "INSERT INTO working_memory (id, bank, content, embed_text, tags_json, veracity, promoted_at, created_at, updated_at) \
                       VALUES (?1, ?2, ?3, ?3, '[]', 'stated', '2026-12-10T00:00:00Z', '2026-12-10T00:00:00Z', '2026-12-10T00:00:00Z')";
        conn.execute(working, rusqlite::params!["wm_legacy_unique", bank, "unique decision"])
            .unwrap();
        conn.execute(
            working,
            rusqlite::params!["wm_legacy_dup_a", bank, "duplicate decision"],
        )
        .unwrap();
        conn.execute(
            working,
            rusqlite::params!["wm_legacy_dup_b", bank, "duplicate decision"],
        )
        .unwrap();
        let episode = "INSERT INTO episodic_memory (id, bank, content, embed_text, tags_json, veracity, created_at, updated_at) \
                       VALUES (?1, ?2, ?3, ?3, '[]', 'stated', '2026-12-10T00:00:00Z', '2026-12-10T00:00:00Z')";
        conn.execute(episode, rusqlite::params!["ep_legacy_unique", bank, "unique decision"])
            .unwrap();
        conn.execute(episode, rusqlite::params!["ep_legacy_dup", bank, "duplicate decision"])
            .unwrap();
        for (id, subject, predicate, object, source) in [
            ("fact_legacy_dangling", "x", "y", "z", "ep_deleted"),
            (
                "fact_legacy_grounded",
                "unique",
                "decision",
                "decision",
                "ep_legacy_unique",
            ),
            (
                "fact_legacy_misattributed",
                "gemini",
                "writes",
                "poetry",
                "ep_legacy_unique",
            ),
        ] {
            conn.execute(
                "INSERT INTO facts (id, bank, subject, predicate, object, content, veracity, source_episode_id, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'inferred', ?7, '2026-12-10T00:00:00Z')",
                rusqlite::params![id, bank, subject, predicate, object, format!("{subject} {predicate} {object}"), source],
            )
            .unwrap();
        }
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_episodic_source_working; \
             ALTER TABLE episodic_memory DROP COLUMN source_working_id; \
             ALTER TABLE facts DROP COLUMN invalidated_at;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 0i64).unwrap();
    }

    let conn = mnemopi::schema::open_beam_db(path).unwrap();
    let unique: Option<String> = conn
        .query_row(
            "SELECT source_working_id FROM episodic_memory WHERE id = 'ep_legacy_unique'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let ambiguous: Option<String> = conn
        .query_row(
            "SELECT source_working_id FROM episodic_memory WHERE id = 'ep_legacy_dup'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let dangling: Option<String> = conn
        .query_row(
            "SELECT source_episode_id FROM facts WHERE id = 'fact_legacy_dangling'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let grounded: Option<String> = conn
        .query_row(
            "SELECT source_episode_id FROM facts WHERE id = 'fact_legacy_grounded'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let misattributed: Option<String> = conn
        .query_row(
            "SELECT source_episode_id FROM facts WHERE id = 'fact_legacy_misattributed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unique.as_deref(), Some("wm_legacy_unique"));
    assert_eq!(
        ambiguous, None,
        "content shared by two working rows must not be guessed"
    );
    assert_eq!(
        dangling, None,
        "a source episode that no longer exists must not be trusted"
    );
    assert_eq!(
        grounded.as_deref(),
        Some("ep_legacy_unique"),
        "a link whose episode states the fact must be kept"
    );
    assert_eq!(
        misattributed, None,
        "a link pinned to an episode that does not state the fact must be dropped"
    );
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
    assert!(version >= 1, "the provenance migration must be recorded");
}
