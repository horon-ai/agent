//! SQLite BEAM schema initialization and bank path resolution for `mnemopi`.

use crate::config::{MnemopiConfig, MnemopiScoping};
use crate::memory_backends::bank::{ProjectIdentity, memories_root_dir, sanitize_label};
use anyhow::Result;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ResolvedMnemopiBanks {
    pub scoping: MnemopiScoping,
    pub project_bank_name: String,
    pub project_db_path: PathBuf,
    pub global_bank_name: String,
    pub global_db_path: PathBuf,
}

impl ResolvedMnemopiBanks {
    pub fn resolve(identity: &ProjectIdentity, config: &MnemopiConfig) -> Result<Self> {
        let base_db = match config.db_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => PathBuf::from(custom),
            None => memories_root_dir()?.join("mnemopi").join("mnemopi.db"),
        };
        let db_dir = base_db
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let global_bank_name = config
            .bank
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_label)
            .unwrap_or_else(|| "default".to_string());

        let primary_bank_dir = db_dir.join("banks").join(&identity.bank_slug);
        let cwd_bank_dir = db_dir.join("banks").join(&identity.cwd_only_slug);
        let (project_bank_name, project_db_path) = if !primary_bank_dir.join("mnemopi.db").exists()
            && identity.cwd_only_slug != identity.bank_slug
            && cwd_bank_dir.join("mnemopi.db").exists()
        {
            (identity.cwd_only_slug.clone(), cwd_bank_dir.join("mnemopi.db"))
        } else {
            (identity.bank_slug.clone(), primary_bank_dir.join("mnemopi.db"))
        };

        Ok(Self {
            scoping: config.scoping,
            project_bank_name,
            project_db_path,
            global_bank_name,
            global_db_path: base_db,
        })
    }

    pub fn write_target(&self, scope: Option<&str>) -> Result<(&str, &Path)> {
        let wants_global = scope.is_some_and(|s| s.trim().eq_ignore_ascii_case("global"));
        match self.scoping {
            MnemopiScoping::PerProject => {
                if wants_global {
                    anyhow::bail!(
                        "Global scope is not available when `mnemopi.scoping = \"per-project\"`. Switch to `per-project-tagged` or `global` to write global memories."
                    );
                }
                Ok((&self.project_bank_name, &self.project_db_path))
            }
            MnemopiScoping::PerProjectTagged => {
                if wants_global {
                    Ok((&self.global_bank_name, &self.global_db_path))
                } else {
                    Ok((&self.project_bank_name, &self.project_db_path))
                }
            }
            MnemopiScoping::Global => Ok((&self.global_bank_name, &self.global_db_path)),
        }
    }

    pub fn read_targets(&self) -> Vec<(&str, &Path)> {
        match self.scoping {
            MnemopiScoping::PerProject => vec![(&self.project_bank_name, &self.project_db_path)],
            MnemopiScoping::PerProjectTagged => vec![
                (&self.project_bank_name, &self.project_db_path),
                (&self.global_bank_name, &self.global_db_path),
            ],
            MnemopiScoping::Global => vec![(&self.global_bank_name, &self.global_db_path)],
        }
    }
}

pub fn open_beam_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS working_memory (
            id TEXT PRIMARY KEY,
            bank TEXT NOT NULL,
            content TEXT NOT NULL,
            embed_text TEXT NOT NULL,
            context TEXT,
            tags_json TEXT NOT NULL DEFAULT '[]',
            veracity TEXT NOT NULL DEFAULT 'stated',
            source_session TEXT,
            turn_index INTEGER NOT NULL DEFAULT 0,
            invalidated_at TEXT,
            promoted_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS episodic_memory (
            id TEXT PRIMARY KEY,
            bank TEXT NOT NULL,
            content TEXT NOT NULL,
            embed_text TEXT NOT NULL,
            context TEXT,
            tags_json TEXT NOT NULL DEFAULT '[]',
            veracity TEXT NOT NULL DEFAULT 'stated',
            tier TEXT NOT NULL DEFAULT 'TIER1',
            access_count INTEGER NOT NULL DEFAULT 0,
            invalidated_at TEXT,
            source_working_id TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS facts (
            id TEXT PRIMARY KEY,
            bank TEXT NOT NULL,
            subject TEXT NOT NULL,
            predicate TEXT NOT NULL,
            object TEXT NOT NULL,
            content TEXT NOT NULL,
            veracity TEXT NOT NULL DEFAULT 'inferred',
            source_episode_id TEXT,
            invalidated_at TEXT,
            created_at TEXT NOT NULL
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS fts_working USING fts5(
            id UNINDEXED,
            embed_text,
            tags_json,
            context,
            tokenize='unicode61'
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS fts_episodes USING fts5(
            id UNINDEXED,
            embed_text,
            tags_json,
            context,
            tokenize='unicode61'
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS fts_facts USING fts5(
            id UNINDEXED,
            content,
            subject,
            predicate,
            object,
            tokenize='unicode61'
        );

        CREATE TRIGGER IF NOT EXISTS trg_working_ai AFTER INSERT ON working_memory BEGIN
            INSERT INTO fts_working(id, embed_text, tags_json, context)
            VALUES (new.id, new.embed_text, new.tags_json, COALESCE(new.context, ''));
        END;
        CREATE TRIGGER IF NOT EXISTS trg_working_ad AFTER DELETE ON working_memory BEGIN
            DELETE FROM fts_working WHERE id = old.id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_working_au AFTER UPDATE ON working_memory BEGIN
            DELETE FROM fts_working WHERE id = old.id;
            INSERT INTO fts_working(id, embed_text, tags_json, context)
            VALUES (new.id, new.embed_text, new.tags_json, COALESCE(new.context, ''));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_episodes_ai AFTER INSERT ON episodic_memory BEGIN
            INSERT INTO fts_episodes(id, embed_text, tags_json, context)
            VALUES (new.id, new.embed_text, new.tags_json, COALESCE(new.context, ''));
        END;
        CREATE TRIGGER IF NOT EXISTS trg_episodes_ad AFTER DELETE ON episodic_memory BEGIN
            DELETE FROM fts_episodes WHERE id = old.id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_episodes_au AFTER UPDATE ON episodic_memory BEGIN
            DELETE FROM fts_episodes WHERE id = old.id;
            INSERT INTO fts_episodes(id, embed_text, tags_json, context)
            VALUES (new.id, new.embed_text, new.tags_json, COALESCE(new.context, ''));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_facts_ai AFTER INSERT ON facts BEGIN
            INSERT INTO fts_facts(id, content, subject, predicate, object)
            VALUES (new.id, new.content, new.subject, new.predicate, new.object);
        END;
        CREATE TRIGGER IF NOT EXISTS trg_facts_ad AFTER DELETE ON facts BEGIN
            DELETE FROM fts_facts WHERE id = old.id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_facts_au AFTER UPDATE ON facts BEGIN
            DELETE FROM fts_facts WHERE id = old.id;
            INSERT INTO fts_facts(id, content, subject, predicate, object)
            VALUES (new.id, new.content, new.subject, new.predicate, new.object);
        END;

        CREATE TABLE IF NOT EXISTS memory_embeddings (
            memory_id TEXT NOT NULL,
            memory_kind TEXT NOT NULL,
            model_id TEXT NOT NULL,
            dim INTEGER NOT NULL,
            vector BLOB NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (memory_id, model_id)
        );

        CREATE TABLE IF NOT EXISTS embedding_refusals (
            memory_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            reason TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (memory_id, model_id)
        );

        CREATE TABLE IF NOT EXISTS annotations (
            id TEXT PRIMARY KEY,
            memory_id TEXT NOT NULL,
            note TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS triples (
            id TEXT PRIMARY KEY,
            bank TEXT NOT NULL,
            subject TEXT NOT NULL,
            predicate TEXT NOT NULL,
            object TEXT NOT NULL,
            weight REAL NOT NULL DEFAULT 1.0,
            source_id TEXT,
            created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_triples_subj ON triples(subject);
        CREATE INDEX IF NOT EXISTS idx_triples_obj ON triples(object);

        CREATE TABLE IF NOT EXISTS consolidation_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            bank TEXT NOT NULL,
            promoted_count INTEGER NOT NULL,
            facts_extracted INTEGER NOT NULL,
            created_at TEXT NOT NULL
        );
        "#,
    )?;
    migrate_provenance(&conn)?;
    Ok(conn)
}

/// Provenance schema version stored in `PRAGMA user_version`.
const PROVENANCE_VERSION: i64 = 1;

fn migrate_provenance(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= PROVENANCE_VERSION {
        return Ok(());
    }
    ensure_column(
        conn,
        "episodic_memory",
        "source_working_id",
        "ALTER TABLE episodic_memory ADD COLUMN source_working_id TEXT",
    )?;
    ensure_column(
        conn,
        "facts",
        "invalidated_at",
        "ALTER TABLE facts ADD COLUMN invalidated_at TEXT",
    )?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_episodic_source_working ON episodic_memory(source_working_id);",
    )?;
    // Rows written before this column carry no source link. Recover one only when the mapping is
    // unambiguous: exactly one promoted working row and one episode share the
    // same bank and content. A guessed link would let one project's edit or
    // delete reach another project's memory.
    conn.execute_batch(
        r#"
        UPDATE episodic_memory AS e
        SET source_working_id = (
            SELECT w.id FROM working_memory AS w
            WHERE w.bank = e.bank
              AND w.content = e.content
              AND w.promoted_at IS NOT NULL
            LIMIT 1
        )
        WHERE e.source_working_id IS NULL
          AND (
            SELECT COUNT(*) FROM working_memory AS w
            WHERE w.bank = e.bank AND w.content = e.content AND w.promoted_at IS NOT NULL
          ) = 1
          AND (
            SELECT COUNT(*) FROM episodic_memory AS e2
            WHERE e2.bank = e.bank AND e2.content = e.content
          ) = 1;

        -- Pre-provenance extraction pinned every fact to the batch's first
        -- episode, so an existing link is trusted only when the cited episode
        -- actually states the fact's subject, predicate and object.
        UPDATE facts SET source_episode_id = NULL
        WHERE source_episode_id IS NOT NULL
          AND NOT EXISTS (
            SELECT 1 FROM episodic_memory AS ep
            WHERE ep.id = facts.source_episode_id
              AND instr(lower(ep.content), lower(facts.subject)) > 0
              AND instr(lower(ep.content), lower(facts.predicate)) > 0
              AND instr(lower(ep.content), lower(facts.object)) > 0
          );
        "#,
    )?;
    conn.pragma_update(None, "user_version", PROVENANCE_VERSION)?;
    Ok(())
}

/// Add a column to a table created before it existed. Another process may add
/// it between the check and the `ALTER`, which is not an error.
fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> Result<()> {
    if column_exists(conn, table, column)? {
        return Ok(());
    }
    match conn.execute(ddl, []) {
        Ok(_) => Ok(()),
        Err(err) => {
            if !column_exists(conn, table, column)? {
                return Err(err.into());
            }
            Ok(())
        }
    }
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}
