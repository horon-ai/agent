//! Mnemopi SQLite BEAM CRUD, embeddings, YAML frontmatter reads, and query cache invalidation.

use super::schema::{self, ResolvedMnemopiBanks};
use crate::config::{MnemopiConfig, MnemopiEmbeddingVariant};
use crate::memory_backends::bank::now_rfc3339;
use crate::memory_backends::redact::{redact_memory_secrets, strip_memory_protocol_tags};
use crate::memory_backends::types::{MemoryEditOutcome, RecallHit, RetainItem};
use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

type EnhancedQueryCacheMap = HashMap<(PathBuf, String), Vec<RecallHit>>;

static ENHANCED_QUERY_CACHE: LazyLock<Mutex<EnhancedQueryCacheMap>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static EMBED_WARNED_SESSIONS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn invalidate_query_cache(db_path: &Path) {
    if let Ok(mut cache) = ENHANCED_QUERY_CACHE.lock() {
        cache.retain(|(path, _), _| path != db_path);
    }
}

pub fn get_cached_recall(db_path: &Path, key: &str) -> Option<Vec<RecallHit>> {
    match ENHANCED_QUERY_CACHE.lock() {
        Ok(cache) => cache.get(&(db_path.to_path_buf(), key.to_string())).cloned(),
        Err(_) => None,
    }
}

pub fn put_cached_recall(db_path: &Path, key: String, hits: Vec<RecallHit>) {
    if let Ok(mut cache) = ENHANCED_QUERY_CACHE.lock() {
        if cache.len() > 256 {
            cache.clear();
        }
        cache.insert((db_path.to_path_buf(), key), hits);
    }
}

/// Active embedder specification for Mnemopi.
#[derive(Debug, Clone)]
pub enum MnemopiEmbedder {
    Disabled,
    Remote {
        api_url: String,
        api_key: Option<String>,
        model: String,
        query_prefix: Option<String>,
        input_type: Option<String>,
    },
    LocalStatic {
        model_id: String,
        variant: MnemopiEmbeddingVariant,
    },
}

impl MnemopiEmbedder {
    pub fn from_config(config: &MnemopiConfig) -> Self {
        if config.no_embeddings {
            return Self::Disabled;
        }
        let remote_url = config
            .embedding_api_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let remote_key = config
            .embedding_api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                if remote_url.is_some() || config.embedding_model.is_some() {
                    match std::env::var("OPENAI_API_KEY") {
                        Ok(s) => {
                            let trimmed = s.trim();
                            (!trimmed.is_empty()).then(|| trimmed.to_string())
                        }
                        Err(_) => None,
                    }
                } else {
                    None
                }
            });
        if remote_url.is_some() || remote_key.is_some() {
            let url = remote_url.unwrap_or_else(|| "https://api.openai.com/v1/embeddings".to_string());
            let model = config
                .embedding_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("text-embedding-3-small")
                .to_string();
            return Self::Remote {
                api_url: url,
                api_key: remote_key,
                model,
                query_prefix: config.embedding_query_prefix.clone(),
                input_type: config.embedding_input_type.clone(),
            };
        }
        // The local static model is selected before its files exist: the first
        // embed starts one background download/load, and a missing or offline
        // model degrades to FTS5 lexical recall instead of disabling the vector
        // voice for the rest of the process. Checking availability here would
        // make the first use the one moment the model can never be prepared.
        Self::LocalStatic {
            model_id: super::static_embed::model_id(config.embedding_variant),
            variant: config.embedding_variant,
        }
    }

    pub fn model_id(&self) -> Option<String> {
        match self {
            Self::Disabled => None,
            Self::Remote { model, .. } => Some(format!("remote:{model}")),
            Self::LocalStatic { model_id, .. } => Some(model_id.clone()),
        }
    }

    pub async fn embed(&self, text: &str, is_query: bool, session_id: &str) -> Option<(String, Vec<f32>)> {
        match self {
            Self::Disabled => None,
            Self::Remote {
                api_url,
                api_key,
                model,
                query_prefix,
                input_type,
            } => {
                let formatted = if is_query {
                    match query_prefix.as_deref() {
                        Some(prefix) if !prefix.is_empty() => format!("{prefix}{text}"),
                        _ => text.to_string(),
                    }
                } else {
                    text.to_string()
                };
                match post_remote_embedding(api_url, api_key.as_deref(), model, &formatted, input_type.as_deref()).await
                {
                    Ok(vec) => Some((format!("remote:{model}"), vec)),
                    Err(err) => {
                        warn_embed_once(session_id, &err.to_string());
                        None
                    }
                }
            }
            Self::LocalStatic { model_id, variant } => match super::static_embed::embed(text, *variant) {
                super::static_embed::EmbedOutcome::Vector(vec) => Some((model_id.clone(), vec)),
                super::static_embed::EmbedOutcome::Preparing => None,
                super::static_embed::EmbedOutcome::Failed(err) => {
                    warn_embed_once(session_id, &err);
                    None
                }
            },
        }
    }
}

/// Record at most one embedding warning per session; returns `true` if newly warned.
pub fn warn_embed_once(session_id: &str, err: &str) -> bool {
    let mut set = EMBED_WARNED_SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
    if set.insert(session_id.to_string()) {
        crate::logging::warn(&format!(
            "mnemopi embedding unavailable for session {session_id}; falling back to FTS5 lexical recall: {err}"
        ));
        true
    } else {
        false
    }
}

pub fn session_had_embedding_warning(session_id: &str) -> bool {
    EMBED_WARNED_SESSIONS
        .lock()
        .map(|set| set.contains(session_id))
        .unwrap_or(false)
}

async fn post_remote_embedding(
    api_url: &str,
    api_key: Option<&str>,
    model: &str,
    input: &str,
    input_type: Option<&str>,
) -> Result<Vec<f32>> {
    let url = if api_url.ends_with("/embeddings") {
        api_url.to_string()
    } else {
        format!("{}/embeddings", api_url.trim_end_matches('/'))
    };
    let client = horon_agent_provider_core::http_tls::client_builder(&url)
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut payload = json!({
        "model": model,
        "input": input,
    });
    if let Some(it) = input_type.map(str::trim).filter(|s| !s.is_empty()) {
        payload["input_type"] = Value::String(it.to_string());
    }
    let mut req = client.post(&url).json(&payload);
    if let Some(token) = api_key {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_else(|_| String::new());
    if !status.is_success() {
        bail!("embedding HTTP {status}: {body}");
    }
    let parsed: Value = serde_json::from_str(&body)?;
    let arr = parsed["data"][0]["embedding"]
        .as_array()
        .ok_or_else(|| anyhow!("missing data[0].embedding in response"))?;
    let mut vec = Vec::with_capacity(arr.len());
    for v in arr {
        vec.push(v.as_f64().unwrap_or(0.0) as f32);
    }
    if vec.is_empty() {
        bail!("empty embedding vector returned");
    }
    Ok(vec)
}

pub fn encode_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &f in vec {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

pub fn decode_f32_le(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (&x, &y) in a.iter().zip(b.iter()) {
        let (xf, yf) = (x as f64, y as f64);
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom == 0.0 {
        0.0
    } else {
        (dot / denom).clamp(-1.0, 1.0)
    }
}

/// Insert one or more items into Mnemopi working memory.
pub async fn retain_items(
    banks: &ResolvedMnemopiBanks,
    config: &MnemopiConfig,
    session_id: &str,
    items: &[RetainItem],
    turn_index: usize,
) -> Result<Vec<String>> {
    let embedder = MnemopiEmbedder::from_config(config);
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let clean_content = redact_memory_secrets(item.content.trim());
        if clean_content.is_empty() {
            continue;
        }
        let embed_text = strip_memory_protocol_tags(&clean_content);
        let clean_context = item
            .context
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(redact_memory_secrets);
        let veracity = normalize_veracity(item.veracity.as_deref());
        let (bank_name, db_path) = banks.write_target(item.scope.as_deref())?;
        let id = format!("wm_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_rfc3339();
        let tags_json = serde_json::to_string(&item.tags)?;

        let embedding = embedder.embed(&embed_text, false, session_id).await;
        let conn = schema::open_beam_db(db_path)?;
        conn.execute(
            r#"
            INSERT INTO working_memory
                (id, bank, content, embed_text, context, tags_json, veracity, source_session, turn_index, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
            "#,
            params![
                id,
                bank_name,
                clean_content,
                embed_text,
                clean_context,
                tags_json,
                veracity,
                session_id,
                turn_index as i64,
                now
            ],
        )?;
        if let Some((model_id, vec)) = embedding {
            upsert_embedding(&conn, &id, "working", &model_id, &vec, &now)?;
        }
        invalidate_query_cache(db_path);
        ids.push(id);
    }
    Ok(ids)
}

/// Upper bound on rows indexed in one delayed pass for a bank.
const BACKFILL_MAX_ROWS: usize = 4096;

static BACKFILLED: LazyLock<Mutex<HashSet<(PathBuf, String)>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Index rows that were retained before the local model finished preparing.
///
/// The first use after a fresh home returns before the model is ready, so those
/// rows are written without an embedding. This pass runs once per bank per
/// process as soon as a query embedding succeeds, and it is bounded: at most
/// [`BACKFILL_MAX_ROWS`] rows go through the active embedder, and a full batch
/// leaves the bank unmarked so the next recall continues. A failed embedding
/// stops the pass and unmarks the bank, so lexical recall stays usable and a
/// later attempt retries.
pub async fn backfill_missing_embeddings(
    db_path: &Path,
    embedder: &MnemopiEmbedder,
    model_id: &str,
    session_id: &str,
) -> Result<usize> {
    let key = (db_path.to_path_buf(), model_id.to_string());
    {
        let mut done = BACKFILLED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !done.insert(key.clone()) {
            return Ok(0);
        }
    }
    let outcome = backfill_pass(db_path, embedder, model_id, session_id).await;
    if outcome.is_err() {
        BACKFILLED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key);
    }
    outcome
}

async fn backfill_pass(db_path: &Path, embedder: &MnemopiEmbedder, model_id: &str, session_id: &str) -> Result<usize> {
    let rows: Vec<(String, String, String)> = {
        let conn = schema::open_beam_db(db_path)?;
        let mut stmt = conn.prepare(
            r#"
            SELECT id, kind, embed_text FROM (
                SELECT id, 'working' AS kind, embed_text FROM working_memory
                WHERE invalidated_at IS NULL AND NOT EXISTS (
                    SELECT 1 FROM memory_embeddings e WHERE e.memory_id = working_memory.id AND e.model_id = ?1
                )
                UNION ALL
                SELECT id, 'episodic' AS kind, embed_text FROM episodic_memory
                WHERE invalidated_at IS NULL AND NOT EXISTS (
                    SELECT 1 FROM memory_embeddings e WHERE e.memory_id = episodic_memory.id AND e.model_id = ?1
                )
            )
            LIMIT ?2
            "#,
        )?;
        let mapped = stmt.query_map(params![model_id, BACKFILL_MAX_ROWS as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        mapped.flatten().collect()
    };
    let full_batch = rows.len() >= BACKFILL_MAX_ROWS;
    let mut indexed = 0usize;
    for (id, kind, embed_text) in rows {
        let Some((_, vector)) = embedder.embed(&embed_text, false, session_id).await else {
            bail!("local embedding became unavailable during backfill");
        };
        let conn = schema::open_beam_db(db_path)?;
        upsert_embedding(&conn, &id, &kind, model_id, &vector, &now_rfc3339())?;
        indexed += 1;
    }
    if indexed > 0 {
        invalidate_query_cache(db_path);
    }
    if full_batch {
        // Leave the bank unmarked so the next recall continues with the rows
        // this bounded pass left behind.
        let key = (db_path.to_path_buf(), model_id.to_string());
        BACKFILLED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key);
    }
    Ok(indexed)
}

pub fn upsert_embedding(
    conn: &Connection,
    memory_id: &str,
    kind: &str,
    model_id: &str,
    vec: &[f32],
    now: &str,
) -> Result<()> {
    conn.execute(
        r#"
        INSERT INTO memory_embeddings (memory_id, memory_kind, model_id, dim, vector, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT(memory_id, model_id) DO UPDATE SET
            dim = excluded.dim,
            vector = excluded.vector,
            updated_at = excluded.updated_at
        "#,
        params![memory_id, kind, model_id, vec.len() as i64, encode_f32_le(vec), now],
    )?;
    Ok(())
}

pub fn normalize_veracity(raw: Option<&str>) -> String {
    match raw.map(str::trim).unwrap_or("stated").to_ascii_lowercase().as_str() {
        "stated" | "true" | "likely_true" | "unknown" | "inferred" | "imported" | "tool" | "false" => {
            raw.unwrap_or("stated").trim().to_ascii_lowercase()
        }
        _ => "stated".to_string(),
    }
}

/// Edit, invalidate, or forget a Mnemopi working, episodic, or fact memory row.
///
/// A working row is the source of its promoted episodic copies, and an episode
/// is the source of the facts and triples extracted from it. Every operation is
/// applied to that provenance chain inside one SQLite transaction, so a derived
/// copy cannot outlive or contradict the entry the user changed.
pub async fn edit_memory(
    banks: &ResolvedMnemopiBanks,
    config: &MnemopiConfig,
    session_id: &str,
    req: crate::memory_backends::types::MemoryEditRequest<'_>,
) -> Result<MemoryEditOutcome> {
    let crate::memory_backends::types::MemoryEditRequest {
        id,
        op,
        content,
        tags,
        veracity,
        reason,
    } = req;
    let op_norm = op.trim().to_ascii_lowercase();
    if !matches!(op_norm.as_str(), "update" | "forget" | "invalidate") {
        bail!("Unsupported memory_edit op '{op}'. Expected: update, forget, invalidate");
    }

    for (_, db_path) in banks.read_targets() {
        if !db_path.exists() {
            continue;
        }
        let conn = schema::open_beam_db(db_path)?;
        let fact: Option<(String, String, String, Option<String>)> = conn
            .query_row(
                "SELECT subject, predicate, object, source_episode_id FROM facts WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        if let Some((subject, predicate, object, source_episode_id)) = fact {
            let now = now_rfc3339();
            match op_norm.as_str() {
                "forget" => {
                    let tx = conn.unchecked_transaction()?;
                    tx.execute(
                        "DELETE FROM triples WHERE subject = ?1 AND predicate = ?2 AND object = ?3 AND source_id IS ?4",
                        params![subject, predicate, object, source_episode_id],
                    )?;
                    tx.execute("DELETE FROM facts WHERE id = ?1", params![id])?;
                    tx.execute("DELETE FROM memory_embeddings WHERE memory_id = ?1", params![id])?;
                    tx.execute("DELETE FROM annotations WHERE memory_id = ?1", params![id])?;
                    tx.commit()?;
                    invalidate_query_cache(db_path);
                    return Ok(MemoryEditOutcome {
                        id: id.to_string(),
                        op: op_norm,
                        status: "ok".to_string(),
                        message: format!("Forgot fact memory '{id}'."),
                        affected_recalled_snapshot: false,
                    });
                }
                "invalidate" => {
                    let tx = conn.unchecked_transaction()?;
                    tx.execute("UPDATE facts SET invalidated_at = ?2 WHERE id = ?1", params![id, now])?;
                    tx.execute(
                        "DELETE FROM triples WHERE subject = ?1 AND predicate = ?2 AND object = ?3 AND source_id IS ?4",
                        params![subject, predicate, object, source_episode_id],
                    )?;
                    if let Some(note) = reason.map(str::trim).filter(|s| !s.is_empty()) {
                        let ann_id = format!("ann_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
                        tx.execute(
                            "INSERT INTO annotations (id, memory_id, note, created_at) VALUES (?1, ?2, ?3, ?4)",
                            params![ann_id, id, redact_memory_secrets(note), now],
                        )?;
                    }
                    tx.commit()?;
                    invalidate_query_cache(db_path);
                    return Ok(MemoryEditOutcome {
                        id: id.to_string(),
                        op: op_norm,
                        status: "ok".to_string(),
                        message: format!("Invalidated fact memory '{id}'."),
                        affected_recalled_snapshot: false,
                    });
                }
                "update" => {
                    if tags.is_some() {
                        bail!("memory_edit op='update' does not accept `tags` for fact entries: facts carry no tags.");
                    }
                    let Some(new_body) = content.map(str::trim).filter(|s| !s.is_empty()) else {
                        bail!("memory_edit op='update' requires non-empty `content`");
                    };
                    let redacted = redact_memory_secrets(new_body);
                    let new_veracity = veracity.map(|v| normalize_veracity(Some(v)));
                    let tx = conn.unchecked_transaction()?;
                    tx.execute(
                        "UPDATE facts SET content = ?2, veracity = COALESCE(?3, veracity) WHERE id = ?1",
                        params![id, redacted, new_veracity],
                    )?;
                    // The graph edge describes the fact that was extracted; a
                    // corrected fact must not keep repeating the old triple.
                    tx.execute(
                        "DELETE FROM triples WHERE subject = ?1 AND predicate = ?2 AND object = ?3 AND source_id IS ?4",
                        params![subject, predicate, object, source_episode_id],
                    )?;
                    tx.commit()?;
                    invalidate_query_cache(db_path);
                    return Ok(MemoryEditOutcome {
                        id: id.to_string(),
                        op: op_norm,
                        status: "ok".to_string(),
                        message: format!("Updated fact memory '{id}'."),
                        affected_recalled_snapshot: false,
                    });
                }
                _ => unreachable!(),
            }
        }

        let kind = if conn
            .query_row("SELECT 1 FROM working_memory WHERE id = ?1", params![id], |_| Ok(true))
            .optional()?
            .unwrap_or(false)
        {
            Some("working")
        } else if conn
            .query_row("SELECT 1 FROM episodic_memory WHERE id = ?1", params![id], |_| Ok(true))
            .optional()?
            .unwrap_or(false)
        {
            Some("episodic")
        } else {
            None
        };

        let Some(kind) = kind else {
            continue;
        };

        let table = if kind == "working" {
            "working_memory"
        } else {
            "episodic_memory"
        };
        let now = now_rfc3339();
        match op_norm.as_str() {
            "forget" => {
                let tx = conn.unchecked_transaction()?;
                if kind == "working" {
                    for episode_id in episode_ids_for_working(&tx, id)? {
                        purge_episode(&tx, &episode_id)?;
                    }
                } else {
                    purge_episode(&tx, id)?;
                }
                tx.execute("DELETE FROM triples WHERE source_id = ?1", params![id])?;
                tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id])?;
                tx.execute("DELETE FROM memory_embeddings WHERE memory_id = ?1", params![id])?;
                tx.execute("DELETE FROM annotations WHERE memory_id = ?1", params![id])?;
                tx.commit()?;
                invalidate_query_cache(db_path);
                return Ok(MemoryEditOutcome {
                    id: id.to_string(),
                    op: op_norm,
                    status: "ok".to_string(),
                    message: format!("Forgot {kind} memory '{id}'."),
                    affected_recalled_snapshot: false,
                });
            }
            "invalidate" => {
                let tx = conn.unchecked_transaction()?;
                tx.execute(
                    &format!("UPDATE {table} SET invalidated_at = ?2, updated_at = ?2 WHERE id = ?1"),
                    params![id, now],
                )?;
                if kind == "working" {
                    for episode_id in episode_ids_for_working(&tx, id)? {
                        invalidate_episode(&tx, &episode_id, &now)?;
                    }
                } else {
                    invalidate_derived_knowledge(&tx, id, &now)?;
                }
                if let Some(note) = reason.map(str::trim).filter(|s| !s.is_empty()) {
                    let ann_id = format!("ann_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
                    tx.execute(
                        "INSERT INTO annotations (id, memory_id, note, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![ann_id, id, redact_memory_secrets(note), now],
                    )?;
                }
                tx.commit()?;
                invalidate_query_cache(db_path);
                return Ok(MemoryEditOutcome {
                    id: id.to_string(),
                    op: op_norm,
                    status: "ok".to_string(),
                    message: format!("Invalidated {kind} memory '{id}'."),
                    affected_recalled_snapshot: false,
                });
            }
            "update" => {
                let Some(new_body) = content.map(str::trim).filter(|s| !s.is_empty()) else {
                    bail!("memory_edit op='update' requires non-empty `content`");
                };
                let redacted = redact_memory_secrets(new_body);
                let embed_text = strip_memory_protocol_tags(&redacted);
                let new_tags = tags.map(serde_json::to_string).transpose()?;
                let new_veracity = veracity.map(|v| normalize_veracity(Some(v)));
                // Embed before opening the transaction: the call is async and
                // the transaction must cover every row for the provenance chain.
                let embedding = MnemopiEmbedder::from_config(config)
                    .embed(&embed_text, false, session_id)
                    .await;
                let tx = conn.unchecked_transaction()?;
                tx.execute(
                    &format!(
                        "UPDATE {table} SET content = ?2, embed_text = ?3, tags_json = COALESCE(?4, tags_json), \
                         veracity = COALESCE(?5, veracity), updated_at = ?6 WHERE id = ?1"
                    ),
                    params![id, redacted, embed_text, new_tags, new_veracity, now],
                )?;
                if let Some((model_id, vec)) = embedding.as_ref() {
                    upsert_embedding(&tx, id, kind, model_id, vec.as_slice(), &now)?;
                }
                if kind == "working" {
                    for episode_id in episode_ids_for_working(&tx, id)? {
                        tx.execute(
                            "UPDATE episodic_memory SET content = ?2, embed_text = ?3, \
                             tags_json = COALESCE(?4, tags_json), veracity = COALESCE(?5, veracity), \
                             updated_at = ?6 WHERE id = ?1",
                            params![episode_id, redacted, embed_text, new_tags, new_veracity, now],
                        )?;
                        if let Some((model_id, vec)) = embedding.as_ref() {
                            upsert_embedding(&tx, &episode_id, "episodic", model_id, vec.as_slice(), &now)?;
                        }
                        // Facts already extracted from the old episode text are
                        // no longer grounded after this edit.
                        drop_derived_knowledge(&tx, &episode_id)?;
                    }
                } else {
                    drop_derived_knowledge(&tx, id)?;
                }
                tx.commit()?;
                invalidate_query_cache(db_path);
                return Ok(MemoryEditOutcome {
                    id: id.to_string(),
                    op: op_norm,
                    status: "ok".to_string(),
                    message: format!("Updated {kind} memory '{id}'."),
                    affected_recalled_snapshot: false,
                });
            }
            _ => unreachable!(),
        }
    }

    bail!("Memory entry '{id}' not found in active mnemopi bank(s).")
}

fn episode_ids_for_working(conn: &Connection, working_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM episodic_memory WHERE source_working_id = ?1")?;
    let rows = stmt.query_map(params![working_id], |row| row.get::<_, String>(0))?;
    Ok(rows.flatten().collect())
}

fn drop_derived_knowledge(conn: &Connection, episode_id: &str) -> Result<()> {
    conn.execute("DELETE FROM facts WHERE source_episode_id = ?1", params![episode_id])?;
    conn.execute("DELETE FROM triples WHERE source_id = ?1", params![episode_id])?;
    Ok(())
}

fn invalidate_derived_knowledge(conn: &Connection, episode_id: &str, now: &str) -> Result<()> {
    conn.execute(
        "UPDATE facts SET invalidated_at = ?2 WHERE source_episode_id = ?1 AND invalidated_at IS NULL",
        params![episode_id, now],
    )?;
    conn.execute("DELETE FROM triples WHERE source_id = ?1", params![episode_id])?;
    Ok(())
}

fn invalidate_episode(conn: &Connection, episode_id: &str, now: &str) -> Result<()> {
    conn.execute(
        "UPDATE episodic_memory SET invalidated_at = ?2, updated_at = ?2 WHERE id = ?1 AND invalidated_at IS NULL",
        params![episode_id, now],
    )?;
    invalidate_derived_knowledge(conn, episode_id, now)
}

fn purge_episode(conn: &Connection, episode_id: &str) -> Result<()> {
    drop_derived_knowledge(conn, episode_id)?;
    conn.execute("DELETE FROM episodic_memory WHERE id = ?1", params![episode_id])?;
    conn.execute(
        "DELETE FROM memory_embeddings WHERE memory_id = ?1",
        params![episode_id],
    )?;
    conn.execute("DELETE FROM annotations WHERE memory_id = ?1", params![episode_id])?;
    Ok(())
}

/// Read one full unclipped entry with YAML frontmatter for `read memory://<id>`,
/// or list recent entries when `id` is empty (`read memory://`).
pub fn read_memory_url(banks: &ResolvedMnemopiBanks, target: &str) -> Result<String> {
    let trimmed = target.trim().trim_matches('/');
    if trimmed.is_empty() {
        let mut lines = vec!["Mnemopi memory entries (newest first):".to_string()];
        for (bank_name, db_path) in banks.read_targets() {
            if !db_path.exists() {
                continue;
            }
            let conn = schema::open_beam_db(db_path)?;
            for (table, kind) in [("working_memory", "working"), ("episodic_memory", "episodic")] {
                let mut stmt = conn.prepare(&format!(
                    "SELECT id, content, created_at FROM {table} WHERE invalidated_at IS NULL ORDER BY updated_at DESC LIMIT 20"
                ))?;
                let rows = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                for row in rows.flatten() {
                    let preview: String = row.1.chars().take(100).collect();
                    lines.push(format!(
                        "- memory://{} [{kind} | {bank_name} | {}] {}",
                        row.0,
                        row.2,
                        preview.replace('\n', " ")
                    ));
                }
            }
        }
        if lines.len() == 1 {
            lines.push("- (no memories stored yet)".to_string());
        }
        return Ok(lines.join("\n"));
    }

    for (_, db_path) in banks.read_targets() {
        if !db_path.exists() {
            continue;
        }
        let conn = schema::open_beam_db(db_path)?;
        if let Some(doc) = read_row_frontmatter(&conn, "working_memory", "working", trimmed)? {
            return Ok(doc);
        }
        if let Some(doc) = read_row_frontmatter(&conn, "episodic_memory", "episodic", trimmed)? {
            return Ok(doc);
        }
        if let Some(row) = conn
            .query_row(
                "SELECT id, bank, subject, predicate, object, content, veracity, created_at, source_episode_id, invalidated_at \
                 FROM facts WHERE id = ?1",
                params![trimmed],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                    ))
                },
            )
            .optional()?
        {
            let mut frontmatter = format!(
                "---\nid: {}\nkind: fact\nbank: {}\neditable: true\nveracity: {}\nsubject: {:?}\npredicate: {:?}\nobject: {:?}\ncreated_at: {}",
                row.0, row.1, row.6, row.2, row.3, row.4, row.7
            );
            if let Some(source) = &row.8 {
                frontmatter.push_str(&format!("\nsource_episode_id: {source}"));
            }
            if let Some(invalidated) = &row.9 {
                frontmatter.push_str(&format!("\ninvalidated_at: {invalidated}"));
            }
            frontmatter.push_str(&format!("\n---\n{}", row.5));
            return Ok(frontmatter);
        }
    }

    bail!("Memory entry 'memory://{trimmed}' not found.")
}

fn read_row_frontmatter(conn: &Connection, table: &str, kind: &str, id: &str) -> Result<Option<String>> {
    let tier_expr = if kind == "episodic" { "tier" } else { "''" };
    let sql = format!(
        "SELECT id, bank, content, context, tags_json, veracity, {tier_expr}, invalidated_at, created_at, updated_at FROM {table} WHERE id = ?1"
    );
    let row = conn
        .query_row(&sql, params![id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
            ))
        })
        .optional()?;
    let Some((id, bank, content, context, tags_json, veracity, tier, invalidated_at, created_at, updated_at)) = row
    else {
        return Ok(None);
    };
    let mut fm = format!(
        "---\nid: {id}\nkind: {kind}\nbank: {bank}\neditable: true\nveracity: {veracity}\ntags: {tags_json}\ncreated_at: {created_at}\nupdated_at: {updated_at}\n"
    );
    if !tier.is_empty() {
        fm.push_str(&format!("tier: {tier}\n"));
    }
    if let Some(ctx) = context {
        fm.push_str(&format!("context: {:?}\n", ctx));
    }
    if let Some(inv) = invalidated_at {
        fm.push_str(&format!("invalidated_at: {inv}\n"));
    }
    fm.push_str("---\n");
    fm.push_str(&content);
    Ok(Some(fm))
}
