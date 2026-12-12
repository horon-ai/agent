//! Mnemopi retrieval: FTS5 BM25, cosine vector similarity, veracity/tier weights,
//! polyphonic 4-voice RRF, enhanced query cache, and optional Judge relevance filter.

use super::schema::{self, ResolvedMnemopiBanks};
use super::store::{self, MnemopiEmbedder, cosine_similarity, decode_f32_le};
use crate::config::{MnemopiConfig, ModelRole, RecallRelevanceMode};
use crate::memory_backends::llm;
use crate::memory_backends::types::{MNEMOPI_RECALL_PREVIEW_CHARS, RecallHit, clip_recall_preview};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn env_weight(name: &str, default: f64) -> f64 {
    match std::env::var(name) {
        Ok(v) => match v.trim().parse::<f64>() {
            Ok(parsed) if parsed.is_finite() && parsed >= 0.0 => parsed,
            _ => default,
        },
        Err(_) => default,
    }
}

pub fn veracity_weight(veracity: &str) -> f64 {
    match veracity.trim().to_ascii_lowercase().as_str() {
        "stated" | "true" | "likely_true" => env_weight("MNEMOPI_STATED_WEIGHT", 1.0),
        "unknown" => env_weight("MNEMOPI_UNKNOWN_WEIGHT", 0.8),
        "inferred" => env_weight("MNEMOPI_INFERRED_WEIGHT", 0.7),
        "imported" => env_weight("MNEMOPI_IMPORTED_WEIGHT", 0.6),
        "tool" => env_weight("MNEMOPI_TOOL_WEIGHT", 0.5),
        "false" => 0.0,
        _ => 0.8,
    }
}

pub fn tier_weight(tier: &str) -> f64 {
    match tier.trim().to_ascii_uppercase().as_str() {
        "TIER1" => 1.0,
        "TIER2" => 0.85,
        "TIER3" => 0.7,
        _ => 1.0,
    }
}

/// Recall memories across the active bank(s), applying scoping merge, weights, and clipping.
pub async fn recall(
    banks: &ResolvedMnemopiBanks,
    config: &MnemopiConfig,
    session_id: &str,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<RecallHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let query_clipped: String = trimmed.chars().take(config.recall_max_query_chars.max(256)).collect();
    let max_hits = limit.unwrap_or(config.recall_limit).clamp(1, 50);
    let embedder = MnemopiEmbedder::from_config(config);
    let query_vec = embedder.embed(&query_clipped, true, session_id).await;

    let mut all_hits: Vec<RecallHit> = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_contents = HashSet::new();

    for (bank_name, db_path) in banks.read_targets() {
        if !db_path.exists() {
            continue;
        }
        // Rows retained while the local model was still preparing have no
        // vector yet. Now that a query embedding succeeded, index them (bounded,
        // once per bank) before the search so the same query can find them.
        if matches!(&embedder, MnemopiEmbedder::LocalStatic { .. })
            && let Some((model_id, _)) = query_vec.as_ref()
            && let Err(err) = store::backfill_missing_embeddings(db_path, &embedder, model_id, session_id).await
        {
            crate::logging::debug(&format!(
                "mnemopi::recall: embedding backfill failed for {}: {err}",
                db_path.display()
            ));
        }
        let cache_key = format!("q={query_clipped}|l={max_hits}|p={}", config.polyphonic_recall);
        let bank_hits = if config.enhanced_recall
            && let Some(cached) = store::get_cached_recall(db_path, &cache_key)
        {
            cached
        } else {
            let hits = recall_one_bank(
                db_path,
                bank_name,
                &query_clipped,
                query_vec.as_ref().map(|(m, v)| (m.as_str(), v.as_slice())),
                config.polyphonic_recall,
                max_hits * 2,
            )?;
            if config.enhanced_recall {
                store::put_cached_recall(db_path, cache_key, hits.clone());
            }
            hits
        };

        for hit in bank_hits {
            let norm_content = hit.content.trim().to_ascii_lowercase();
            if seen_ids.insert(hit.id.clone()) && seen_contents.insert(norm_content) {
                all_hits.push(hit);
            }
        }
    }

    all_hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    all_hits.truncate(max_hits);

    // Optional Judge relevance filter (`off` / `auto` / `on`).
    let should_judge = match config.recall_relevance {
        RecallRelevanceMode::Off => false,
        RecallRelevanceMode::On => !all_hits.is_empty(),
        RecallRelevanceMode::Auto => all_hits.len() > 3,
    };
    if should_judge
        && crate::provider::active_provider_fork().is_some()
        && let Ok(filtered) = filter_hits_with_judge(&query_clipped, &all_hits).await
    {
        all_hits = filtered;
    }

    Ok(all_hits)
}

#[derive(Debug, Clone)]
struct RawCandidate {
    id: String,
    kind: String,
    bank: String,
    content: String,
    tags: Vec<String>,
    veracity: String,
    tier: String,
    created_at: String,
    fts_score: f64,
    vec_score: f64,
    graph_score: f64,
    recency_rank: usize,
}

fn recall_one_bank(
    db_path: &Path,
    bank_name: &str,
    query: &str,
    query_vec: Option<(&str, &[f32])>,
    polyphonic: bool,
    limit: usize,
) -> Result<Vec<RecallHit>> {
    let conn = schema::open_beam_db(db_path)?;
    let mut map: HashMap<String, RawCandidate> = HashMap::new();
    let fts_expr = build_fts_query(query);

    // 1. Lexical FTS5 candidates across working, episodic, facts.
    if !fts_expr.is_empty() {
        collect_fts_table(&conn, &mut map, "working", bank_name, &fts_expr, limit)?;
        collect_fts_table(&conn, &mut map, "episodic", bank_name, &fts_expr, limit)?;
        collect_fts_facts(&conn, &mut map, bank_name, &fts_expr, limit)?;
    }

    // 2. Fallback LIKE / recency scan if FTS returned few results or query has punctuation.
    if map.len() < limit {
        collect_recent_scan(&conn, &mut map, query, bank_name, limit)?;
    }

    // 3. Vector cosine voice (only comparing matching `model_id`).
    if let Some((model_id, qvec)) = query_vec {
        let mut stmt =
            conn.prepare("SELECT memory_id, memory_kind, vector FROM memory_embeddings WHERE model_id = ?1")?;
        let rows = stmt.query_map(params![model_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        for row in rows.flatten() {
            let (mem_id, kind, blob) = row;
            let vec = decode_f32_le(&blob);
            let sim = cosine_similarity(qvec, &vec);
            if sim <= 0.05 {
                continue;
            }
            if let Some(cand) = map.get_mut(&mem_id) {
                cand.vec_score = sim;
            } else if let Some(mut cand) = load_candidate_by_id(&conn, &mem_id, &kind, bank_name)? {
                cand.vec_score = sim;
                map.insert(mem_id, cand);
            }
        }
    }

    // 4. Polyphonic entity graph voice (`triples`).
    if polyphonic {
        let tokens = query_tokens(query);
        if !tokens.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT source_id, subject, predicate, object, weight FROM triples WHERE source_id IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                ))
            })?;
            for row in rows.flatten() {
                let (source_id, subj, pred, obj, weight) = row;
                let hay = format!("{subj} {pred} {obj}").to_ascii_lowercase();
                let matches = tokens.iter().filter(|t| hay.contains(t.as_str())).count();
                if matches > 0
                    && let Some(cand) = map.get_mut(&source_id)
                {
                    cand.graph_score += (matches as f64) * weight;
                }
            }
        }
    }

    let mut candidates: Vec<RawCandidate> = map.into_values().collect();
    // Assign recency ranks (newest created_at = rank 1).
    candidates.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    for (idx, c) in candidates.iter_mut().enumerate() {
        c.recency_rank = idx + 1;
    }

    let scored: Vec<RecallHit> = if polyphonic {
        score_polyphonic_rrf(&candidates)
    } else {
        score_weighted_hybrid(&candidates)
    };

    let mut out = scored;
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    out.truncate(limit);

    // Bump access_count for returned episodes.
    for hit in &out {
        if hit.kind == "episodic"
            && let Err(err) = conn.execute(
                "UPDATE episodic_memory SET access_count = access_count + 1 WHERE id = ?1",
                params![hit.id],
            )
        {
            crate::logging::debug(&format!(
                "mnemopi::recall: failed updating access_count for {}: {err}",
                hit.id
            ));
        }
    }
    Ok(out)
}

fn score_weighted_hybrid(candidates: &[RawCandidate]) -> Vec<RecallHit> {
    candidates
        .iter()
        .filter_map(|c| {
            let vw = veracity_weight(&c.veracity);
            if vw <= 0.0 {
                return None;
            }
            let tw = if c.kind == "episodic" {
                tier_weight(&c.tier)
            } else {
                1.0
            };
            let base = if c.vec_score > 0.0 && c.fts_score > 0.0 {
                0.55 * c.vec_score + 0.45 * c.fts_score
            } else if c.vec_score > 0.0 {
                c.vec_score
            } else {
                c.fts_score
            };
            if base <= 0.0 {
                return None;
            }
            let score = base * vw * tw;
            let (preview, clipped) = clip_recall_preview(&c.id, &c.content, MNEMOPI_RECALL_PREVIEW_CHARS);
            Some(RecallHit {
                id: c.id.clone(),
                kind: c.kind.clone(),
                bank: c.bank.clone(),
                content: c.content.clone(),
                preview,
                clipped,
                score,
                tags: c.tags.clone(),
                veracity: Some(c.veracity.clone()),
                created_at: Some(c.created_at.clone()),
            })
        })
        .collect()
}

fn score_polyphonic_rrf(candidates: &[RawCandidate]) -> Vec<RecallHit> {
    const K: f64 = 60.0;
    let rank_by = |key_fn: fn(&RawCandidate) -> f64| -> HashMap<String, usize> {
        let mut items: Vec<(&str, f64)> = candidates
            .iter()
            .filter_map(|c| {
                let s = key_fn(c);
                (s > 0.0).then_some((c.id.as_str(), s))
            })
            .collect();
        items.sort_by(|a, b| b.1.total_cmp(&a.1));
        items
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id.to_string(), i + 1))
            .collect()
    };
    let fts_ranks = rank_by(|c| c.fts_score);
    let vec_ranks = rank_by(|c| c.vec_score);
    let graph_ranks = rank_by(|c| c.graph_score);

    candidates
        .iter()
        .filter_map(|c| {
            let vw = veracity_weight(&c.veracity);
            if vw <= 0.0 {
                return None;
            }
            let tw = if c.kind == "episodic" {
                tier_weight(&c.tier)
            } else {
                1.0
            };
            let mut rrf = 0.0;
            if let Some(&r) = fts_ranks.get(&c.id) {
                rrf += 1.0 / (K + r as f64);
            }
            if let Some(&r) = vec_ranks.get(&c.id) {
                rrf += 1.0 / (K + r as f64);
            }
            if let Some(&r) = graph_ranks.get(&c.id) {
                rrf += 1.0 / (K + r as f64);
            }
            if rrf == 0.0 {
                return None;
            }
            rrf += 0.25 / (K + c.recency_rank as f64);
            let score = rrf * vw * tw;
            let (preview, clipped) = clip_recall_preview(&c.id, &c.content, MNEMOPI_RECALL_PREVIEW_CHARS);
            Some(RecallHit {
                id: c.id.clone(),
                kind: c.kind.clone(),
                bank: c.bank.clone(),
                content: c.content.clone(),
                preview,
                clipped,
                score,
                tags: c.tags.clone(),
                veracity: Some(c.veracity.clone()),
                created_at: Some(c.created_at.clone()),
            })
        })
        .collect()
}

fn collect_fts_table(
    conn: &Connection,
    map: &mut HashMap<String, RawCandidate>,
    kind: &str,
    bank_name: &str,
    fts_expr: &str,
    limit: usize,
) -> Result<()> {
    let (table, fts, tier_col) = match kind {
        "working" => ("working_memory", "fts_working", "'TIER1'"),
        "episodic" => ("episodic_memory", "fts_episodes", "m.tier"),
        _ => return Ok(()),
    };
    let sql = format!(
        r#"
        SELECT m.id, m.content, m.tags_json, m.veracity, {tier_col}, m.created_at, bm25({fts})
        FROM {fts} f
        JOIN {table} m ON m.id = f.id
        WHERE {fts} MATCH ?1 AND m.invalidated_at IS NULL
        ORDER BY bm25({fts}) ASC
        LIMIT ?2
        "#
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![fts_expr, limit as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, f64>(6)?,
        ))
    })?;
    for row in rows.flatten() {
        let (id, content, tags_json, veracity, tier, created_at, bm25_val) = row;
        let norm_score = 1.0 / (1.0 + bm25_val.abs());
        let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_else(|_| Vec::new());
        map.entry(id.clone())
            .and_modify(|c| c.fts_score = c.fts_score.max(norm_score))
            .or_insert(RawCandidate {
                id,
                kind: kind.to_string(),
                bank: bank_name.to_string(),
                content,
                tags,
                veracity,
                tier,
                created_at,
                fts_score: norm_score,
                vec_score: 0.0,
                graph_score: 0.0,
                recency_rank: 0,
            });
    }
    Ok(())
}

fn collect_fts_facts(
    conn: &Connection,
    map: &mut HashMap<String, RawCandidate>,
    bank_name: &str,
    fts_expr: &str,
    limit: usize,
) -> Result<()> {
    let mut stmt = conn.prepare(
        r#"
        SELECT m.id, m.content, m.veracity, m.created_at, bm25(fts_facts)
        FROM fts_facts f
        JOIN facts m ON m.id = f.id
        LEFT JOIN episodic_memory ep ON ep.id = m.source_episode_id
        WHERE fts_facts MATCH ?1
          AND m.invalidated_at IS NULL
          AND (m.source_episode_id IS NULL OR ep.invalidated_at IS NULL)
        ORDER BY bm25(fts_facts) ASC
        LIMIT ?2
        "#,
    )?;
    let rows = stmt.query_map(params![fts_expr, limit as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, f64>(4)?,
        ))
    })?;
    for row in rows.flatten() {
        let (id, content, veracity, created_at, bm25_val) = row;
        let norm_score = 1.0 / (1.0 + bm25_val.abs());
        map.entry(id.clone())
            .and_modify(|c| c.fts_score = c.fts_score.max(norm_score))
            .or_insert(RawCandidate {
                id,
                kind: "fact".to_string(),
                bank: bank_name.to_string(),
                content,
                tags: Vec::new(),
                veracity,
                tier: "TIER1".to_string(),
                created_at,
                fts_score: norm_score,
                vec_score: 0.0,
                graph_score: 0.0,
                recency_rank: 0,
            });
    }
    Ok(())
}

fn collect_recent_scan(
    conn: &Connection,
    map: &mut HashMap<String, RawCandidate>,
    query: &str,
    bank_name: &str,
    limit: usize,
) -> Result<()> {
    let tokens = query_tokens(query);
    if tokens.is_empty() {
        return Ok(());
    }
    for (table, kind) in [("working_memory", "working"), ("episodic_memory", "episodic")] {
        let tier_col = if kind == "episodic" { "tier" } else { "'TIER1'" };
        let sql = format!(
            "SELECT id, content, tags_json, veracity, {tier_col}, created_at FROM {table} WHERE invalidated_at IS NULL ORDER BY updated_at DESC LIMIT 100"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows.flatten() {
            let (id, content, tags_json, veracity, tier, created_at) = row;
            if map.contains_key(&id) {
                continue;
            }
            let lower = format!("{content} {tags_json}").to_ascii_lowercase();
            let hits = tokens.iter().filter(|t| lower.contains(t.as_str())).count();
            if hits == 0 {
                continue;
            }
            let overlap = (hits as f64) / (tokens.len() as f64);
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_else(|_| Vec::new());
            map.insert(
                id.clone(),
                RawCandidate {
                    id,
                    kind: kind.to_string(),
                    bank: bank_name.to_string(),
                    content,
                    tags,
                    veracity,
                    tier,
                    created_at,
                    fts_score: overlap * 0.5,
                    vec_score: 0.0,
                    graph_score: 0.0,
                    recency_rank: 0,
                },
            );
            if map.len() >= limit * 2 {
                break;
            }
        }
    }
    Ok(())
}

fn load_candidate_by_id(conn: &Connection, id: &str, kind: &str, bank_name: &str) -> Result<Option<RawCandidate>> {
    let table = match kind {
        "working" => "working_memory",
        "episodic" => "episodic_memory",
        _ => return Ok(None),
    };
    let tier_col = if kind == "episodic" { "tier" } else { "'TIER1'" };
    let sql = format!(
        "SELECT id, content, tags_json, veracity, {tier_col}, created_at FROM {table} WHERE id = ?1 AND invalidated_at IS NULL"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![id])?;
    if let Some(r) = rows.next()? {
        let tags_json: String = r.get(2)?;
        return Ok(Some(RawCandidate {
            id: r.get(0)?,
            kind: kind.to_string(),
            bank: bank_name.to_string(),
            content: r.get(1)?,
            tags: serde_json::from_str(&tags_json).unwrap_or_else(|_| Vec::new()),
            veracity: r.get(3)?,
            tier: r.get(4)?,
            created_at: r.get(5)?,
            fts_score: 0.0,
            vec_score: 0.0,
            graph_score: 0.0,
            recency_rank: 0,
        }));
    }
    Ok(None)
}

fn query_tokens(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.chars().count() >= 2)
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens.truncate(16);
    tokens
}

fn build_fts_query(query: &str) -> String {
    let tokens = query_tokens(query);
    if tokens.is_empty() {
        return String::new();
    }
    tokens
        .into_iter()
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

async fn filter_hits_with_judge(query: &str, hits: &[RecallHit]) -> Result<Vec<RecallHit>> {
    let mut prompt = format!("Query: {query}\n\nCandidate memories:\n");
    for hit in hits {
        prompt.push_str(&format!("- {}: {}\n", hit.id, hit.preview));
    }
    let system = "Select only memory IDs that are directly useful for answering the query. Reply with ONLY a JSON array of ID strings, e.g. [\"wm_abc\"].";
    let resp = llm::complete_text(None, ModelRole::Judge, system, &prompt).await?;
    let val = llm::extract_json_value(&resp)?;
    let Some(arr) = val.as_array() else {
        return Ok(hits.to_vec());
    };
    let keep: HashSet<String> = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
    Ok(hits.iter().filter(|h| keep.contains(&h.id)).cloned().collect())
}
