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
    Ok(conn)
}
