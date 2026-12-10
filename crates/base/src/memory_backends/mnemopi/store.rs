//! Mnemopi SQLite BEAM CRUD, embeddings, YAML frontmatter reads, and query cache invalidation.

use super::schema::{self, ResolvedMnemopiBanks};
use crate::config::MnemopiConfig;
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
    LocalOnnx {
        model_id: String,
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
        #[cfg(feature = "embeddings")]
        {
            if crate::embedding::is_model_available() {
                return Self::LocalOnnx {
                    model_id: format!("local:minilm-{}", config.embedding_variant.as_str()),
                };
            }
        }
        Self::Disabled
    }

    pub fn model_id(&self) -> Option<String> {
        match self {
            Self::Disabled => None,
            Self::Remote { model, .. } => Some(format!("remote:{model}")),
            Self::LocalOnnx { model_id } => Some(model_id.clone()),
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
            Self::LocalOnnx { model_id } => {
                #[cfg(feature = "embeddings")]
                {
                    match crate::embedding::embed(text) {
                        Ok(vec) => Some((model_id.clone(), vec)),
                        Err(err) => {
                            warn_embed_once(session_id, &err.to_string());
                            None
                        }
                    }
                }
                #[cfg(not(feature = "embeddings"))]
                {
                    crate::logging::debug(&format!(
                        "mnemopi::embed: local ONNX disabled in this build (model={model_id}, query={is_query}, session={session_id}, len={})",
                        text.len()
                    ));
                    None
                }
            }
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
    let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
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

/// Edit, invalidate, or forget a Mnemopi memory row (`facts` rows are refused as `not_editable`).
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
        // Facts are derived read-only records.
        let is_fact: bool = conn
            .query_row("SELECT 1 FROM facts WHERE id = ?1", params![id], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if is_fact {
            return Ok(MemoryEditOutcome {
                id: id.to_string(),
                op: op_norm,
                status: "not_editable".to_string(),
                message: format!(
                    "not_editable: '{id}' is a derived fact row and cannot be edited directly. Edit or invalidate its source working/episodic memory instead."
                ),
                affected_recalled_snapshot: false,
            });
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
                conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id])?;
                conn.execute("DELETE FROM memory_embeddings WHERE memory_id = ?1", params![id])?;
                conn.execute("DELETE FROM annotations WHERE memory_id = ?1", params![id])?;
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
                conn.execute(
                    &format!("UPDATE {table} SET invalidated_at = ?2, updated_at = ?2 WHERE id = ?1"),
                    params![id, now],
                )?;
                if let Some(note) = reason.map(str::trim).filter(|s| !s.is_empty()) {
                    let ann_id = format!("ann_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
                    conn.execute(
                        "INSERT INTO annotations (id, memory_id, note, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![ann_id, id, redact_memory_secrets(note), now],
                    )?;
                }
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
                if let Some(tags_json) = new_tags {
                    conn.execute(
                        &format!("UPDATE {table} SET content = ?2, embed_text = ?3, tags_json = ?4, updated_at = ?5 WHERE id = ?1"),
                        params![id, redacted, embed_text, tags_json, now],
                    )?;
                } else {
                    conn.execute(
                        &format!("UPDATE {table} SET content = ?2, embed_text = ?3, updated_at = ?4 WHERE id = ?1"),
                        params![id, redacted, embed_text, now],
                    )?;
                }
                if let Some(v) = new_veracity {
                    conn.execute(
                        &format!("UPDATE {table} SET veracity = ?2, updated_at = ?3 WHERE id = ?1"),
                        params![id, v, now],
                    )?;
                }
                let embedder = MnemopiEmbedder::from_config(config);
                if let Some((model_id, vec)) = embedder.embed(&embed_text, false, session_id).await {
                    upsert_embedding(&conn, id, kind, &model_id, &vec, &now)?;
                }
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
                "SELECT id, bank, subject, predicate, object, content, veracity, created_at FROM facts WHERE id = ?1",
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
                    ))
                },
            )
            .optional()?
        {
            return Ok(format!(
                "---\nid: {}\nkind: fact\nbank: {}\neditable: false\nveracity: {}\nsubject: {:?}\npredicate: {:?}\nobject: {:?}\ncreated_at: {}\n---\n{}",
                row.0, row.1, row.6, row.2, row.3, row.4, row.7, row.5
            ));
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
