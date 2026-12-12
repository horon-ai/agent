//! SQLite coordinator storage for the `local` background session-summary backend.
//!
//! Tracks scanned threads, Phase 1 leases and extracted raw memories, and Phase 2
//! project consolidation leases, heartbeats, and input/done watermarks.

use crate::memory_backends::bank::{memories_root_dir, now_unix_secs};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stage1Output {
    pub thread_id: String,
    pub project_slug: String,
    pub rollout_slug: String,
    pub rollout_summary: String,
    pub raw_memory: String,
    pub source_updated_at: i64,
    pub generated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectJobState {
    pub project_slug: String,
    pub input_watermark: i64,
    pub done_watermark: i64,
    pub lease_owner: Option<String>,
    pub lease_expires_at: i64,
    pub retry_after: i64,
    pub last_error: Option<String>,
}

pub fn coordinator_db_path() -> Result<PathBuf> {
    Ok(memories_root_dir()?.join("local").join("coordinator.sqlite"))
}

pub fn open_coordinator_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;

        CREATE TABLE IF NOT EXISTS threads (
            thread_id TEXT PRIMARY KEY,
            project_slug TEXT NOT NULL,
            source_updated_at INTEGER NOT NULL,
            lease_owner TEXT,
            lease_expires_at INTEGER NOT NULL DEFAULT 0,
            retry_after INTEGER NOT NULL DEFAULT 0,
            last_error TEXT
        );

        CREATE TABLE IF NOT EXISTS stage1_outputs (
            thread_id TEXT PRIMARY KEY,
            project_slug TEXT NOT NULL,
            rollout_slug TEXT NOT NULL,
            rollout_summary TEXT NOT NULL,
            raw_memory TEXT NOT NULL,
            source_updated_at INTEGER NOT NULL,
            generated_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_stage1_project
            ON stage1_outputs(project_slug, generated_at DESC);

        CREATE TABLE IF NOT EXISTS jobs (
            project_slug TEXT PRIMARY KEY,
            input_watermark INTEGER NOT NULL DEFAULT 0,
            done_watermark INTEGER NOT NULL DEFAULT 0,
            lease_owner TEXT,
            lease_expires_at INTEGER NOT NULL DEFAULT 0,
            heartbeat_at INTEGER NOT NULL DEFAULT 0,
            retry_after INTEGER NOT NULL DEFAULT 0,
            last_error TEXT
        );
        "#,
    )?;
    Ok(conn)
}

/// Claim a Phase 1 lease for `thread_id` if its `source_updated_at` is newer than
/// any existing `stage1_outputs` row and no unexpired lease/retry window blocks it.
pub fn try_claim_stage1_lease(
    conn: &Connection,
    thread_id: &str,
    project_slug: &str,
    source_updated_at: i64,
    lease_owner: &str,
    lease_seconds: u64,
) -> Result<bool> {
    let now = now_unix_secs();
    let already_fresh: Option<i64> = conn
        .query_row(
            "SELECT source_updated_at FROM stage1_outputs WHERE thread_id = ?1",
            params![thread_id],
            |row| row.get(0),
        )
        .optional()?;
    if already_fresh.is_some_and(|ts| ts >= source_updated_at) {
        return Ok(false);
    }

    conn.execute(
        "INSERT OR IGNORE INTO threads (thread_id, project_slug, source_updated_at) VALUES (?1, ?2, ?3)",
        params![thread_id, project_slug, source_updated_at],
    )?;
    let expires = now.saturating_add(lease_seconds as i64);
    let updated = conn.execute(
        r#"
        UPDATE threads
        SET project_slug = ?2,
            source_updated_at = ?3,
            lease_owner = ?4,
            lease_expires_at = ?5
        WHERE thread_id = ?1
          AND (lease_owner IS NULL OR lease_expires_at <= ?6)
          AND retry_after <= ?6
        "#,
        params![thread_id, project_slug, source_updated_at, lease_owner, expires, now],
    )?;
    Ok(updated > 0)
}

pub fn complete_stage1_output(conn: &Connection, output: &Stage1Output, lease_owner: &str) -> Result<()> {
    let now = now_unix_secs();
    conn.execute(
        r#"
        INSERT INTO stage1_outputs
            (thread_id, project_slug, rollout_slug, rollout_summary, raw_memory, source_updated_at, generated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT(thread_id) DO UPDATE SET
            project_slug = excluded.project_slug,
            rollout_slug = excluded.rollout_slug,
            rollout_summary = excluded.rollout_summary,
            raw_memory = excluded.raw_memory,
            source_updated_at = excluded.source_updated_at,
            generated_at = excluded.generated_at
        "#,
        params![
            output.thread_id,
            output.project_slug,
            output.rollout_slug,
            output.rollout_summary,
            output.raw_memory,
            output.source_updated_at,
            output.generated_at
        ],
    )?;
    conn.execute(
        "UPDATE threads SET lease_owner = NULL, lease_expires_at = 0, last_error = NULL WHERE thread_id = ?1 AND lease_owner = ?2",
        params![output.thread_id, lease_owner],
    )?;
    mark_project_dirty(conn, &output.project_slug, now)?;
    Ok(())
}

/// Extend a live Stage 1 claim so a long model call keeps ownership.
pub fn heartbeat_stage1_lease(conn: &Connection, thread_id: &str, lease_owner: &str, lease_seconds: u64) -> Result<()> {
    let now = now_unix_secs();
    let expires = now.saturating_add(lease_seconds as i64);
    conn.execute(
        "UPDATE threads SET lease_expires_at = ?3 WHERE thread_id = ?1 AND lease_owner = ?2",
        params![thread_id, lease_owner, expires],
    )?;
    Ok(())
}

pub fn fail_stage1_lease(
    conn: &Connection,
    thread_id: &str,
    lease_owner: &str,
    retry_delay_seconds: u64,
    error: &str,
) -> Result<()> {
    let retry_after = now_unix_secs().saturating_add(retry_delay_seconds as i64);
    conn.execute(
        "UPDATE threads SET lease_owner = NULL, lease_expires_at = 0, retry_after = ?3, last_error = ?4 WHERE thread_id = ?1 AND lease_owner = ?2",
        params![thread_id, lease_owner, retry_after, error],
    )?;
    Ok(())
}

pub fn mark_project_dirty(conn: &Connection, project_slug: &str, now: i64) -> Result<()> {
    conn.execute(
        r#"
        INSERT INTO jobs (project_slug, input_watermark, done_watermark)
        VALUES (?1, MAX(1, ?2), 0)
        ON CONFLICT(project_slug) DO UPDATE SET
            input_watermark = MAX(jobs.input_watermark + 1, ?2)
        "#,
        params![project_slug, now],
    )?;
    Ok(())
}

pub fn try_claim_phase2_lease(
    conn: &Connection,
    project_slug: &str,
    lease_owner: &str,
    lease_seconds: u64,
    force: bool,
) -> Result<Option<i64>> {
    let now = now_unix_secs();
    let expires = now.saturating_add(lease_seconds as i64);
    if force {
        mark_project_dirty(conn, project_slug, now)?;
    }
    let updated = if force {
        conn.execute(
            r#"
            UPDATE jobs
            SET lease_owner = ?2, lease_expires_at = ?3, heartbeat_at = ?4
            WHERE project_slug = ?1
              AND (lease_owner IS NULL OR lease_expires_at <= ?4)
            "#,
            params![project_slug, lease_owner, expires, now],
        )?
    } else {
        conn.execute(
            r#"
            UPDATE jobs
            SET lease_owner = ?2, lease_expires_at = ?3, heartbeat_at = ?4
            WHERE project_slug = ?1
              AND input_watermark > done_watermark
              AND (lease_owner IS NULL OR lease_expires_at <= ?4)
              AND retry_after <= ?4
            "#,
            params![project_slug, lease_owner, expires, now],
        )?
    };
    if updated == 0 {
        return Ok(None);
    }
    let wm: i64 = conn.query_row(
        "SELECT input_watermark FROM jobs WHERE project_slug = ?1",
        params![project_slug],
        |row| row.get(0),
    )?;
    Ok(Some(wm))
}

pub fn heartbeat_phase2_lease(
    conn: &Connection,
    project_slug: &str,
    lease_owner: &str,
    lease_seconds: u64,
) -> Result<()> {
    let now = now_unix_secs();
    let expires = now.saturating_add(lease_seconds as i64);
    conn.execute(
        "UPDATE jobs SET lease_expires_at = ?3, heartbeat_at = ?4 WHERE project_slug = ?1 AND lease_owner = ?2",
        params![project_slug, lease_owner, expires, now],
    )?;
    Ok(())
}

pub fn complete_phase2_lease(
    conn: &Connection,
    project_slug: &str,
    lease_owner: &str,
    done_watermark: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET done_watermark = MAX(done_watermark, ?3), lease_owner = NULL, lease_expires_at = 0, last_error = NULL WHERE project_slug = ?1 AND lease_owner = ?2",
        params![project_slug, lease_owner, done_watermark],
    )?;
    Ok(())
}

pub fn fail_phase2_lease(
    conn: &Connection,
    project_slug: &str,
    lease_owner: &str,
    retry_delay_seconds: u64,
    error: &str,
) -> Result<()> {
    let retry_after = now_unix_secs().saturating_add(retry_delay_seconds as i64);
    conn.execute(
        "UPDATE jobs SET lease_owner = NULL, lease_expires_at = 0, retry_after = ?3, last_error = ?4 WHERE project_slug = ?1 AND lease_owner = ?2",
        params![project_slug, lease_owner, retry_after, error],
    )?;
    Ok(())
}

pub fn list_stage1_outputs(conn: &Connection, project_slug: &str, limit: usize) -> Result<Vec<Stage1Output>> {
    let mut stmt = conn.prepare(
        r#"
        SELECT thread_id, project_slug, rollout_slug, rollout_summary, raw_memory, source_updated_at, generated_at
        FROM stage1_outputs
        WHERE project_slug = ?1
        ORDER BY generated_at DESC
        LIMIT ?2
        "#,
    )?;
    let rows = stmt.query_map(params![project_slug, limit as i64], |row| {
        Ok(Stage1Output {
            thread_id: row.get(0)?,
            project_slug: row.get(1)?,
            rollout_slug: row.get(2)?,
            rollout_summary: row.get(3)?,
            raw_memory: row.get(4)?,
            source_updated_at: row.get(5)?,
            generated_at: row.get(6)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn get_job_state(conn: &Connection, project_slug: &str) -> Result<Option<ProjectJobState>> {
    conn.query_row(
        "SELECT project_slug, input_watermark, done_watermark, lease_owner, lease_expires_at, retry_after, last_error FROM jobs WHERE project_slug = ?1",
        params![project_slug],
        |row| {
            Ok(ProjectJobState {
                project_slug: row.get(0)?,
                input_watermark: row.get(1)?,
                done_watermark: row.get(2)?,
                lease_owner: row.get(3)?,
                lease_expires_at: row.get(4)?,
                retry_after: row.get(5)?,
                last_error: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub fn clear_project_state(conn: &Connection, project_slug: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM stage1_outputs WHERE project_slug = ?1",
        params![project_slug],
    )?;
    conn.execute("DELETE FROM threads WHERE project_slug = ?1", params![project_slug])?;
    conn.execute("DELETE FROM jobs WHERE project_slug = ?1", params![project_slug])?;
    Ok(())
}
