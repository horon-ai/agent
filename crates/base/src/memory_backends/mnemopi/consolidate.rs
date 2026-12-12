//! Mnemopi sleep consolidation: working -> episodic promotion, tier aging,
//! proactive linking, and optional LLM (`smol` / `remote`) fact & triple extraction.

use super::schema::{self, ResolvedMnemopiBanks};
use super::store;
use crate::config::{MnemopiConfig, MnemopiLlmMode, ModelRole};
use crate::memory_backends::bank::now_rfc3339;
use crate::memory_backends::llm;
use crate::memory_backends::redact::redact_memory_secrets;
use anyhow::Result;
use rusqlite::params;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct SleepOutcome {
    pub promoted: usize,
    pub facts_extracted: usize,
    pub triples_linked: usize,
}

#[derive(Debug, Deserialize)]
struct ExtractedFactJson {
    #[serde(default)]
    episode_id: String,
    subject: String,
    predicate: String,
    object: String,
    #[serde(default)]
    content: String,
}

/// A working-memory row promoted into one episodic row during this sleep pass.
#[derive(Debug, Clone)]
pub struct PromotedEpisode {
    pub id: String,
    pub content: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ExtractionPayloadJson {
    #[serde(default)]
    facts: Vec<ExtractedFactJson>,
}

const EXTRACT_FACTS_SYSTEM: &str = r#"Extract durable atomic subject-predicate-object facts from the following promoted session episodes.
Each episode starts with its ID in square brackets. Respond with ONLY a valid JSON object:
{
  "facts": [
    { "episode_id": "ep_...", "subject": "...", "predicate": "...", "object": "...", "content": "Complete concise sentence" }
  ]
}
Copy the bracketed ID of the episode that states the fact into "episode_id". Never include credentials or secrets."#;

pub async fn run_sleep_consolidation(banks: &ResolvedMnemopiBanks, config: &MnemopiConfig) -> Result<SleepOutcome> {
    let mut total = SleepOutcome::default();
    for (bank_name, db_path) in banks.read_targets() {
        if !db_path.exists() {
            continue;
        }
        let one = consolidate_one_bank(db_path, bank_name, config).await?;
        total.promoted += one.promoted;
        total.facts_extracted += one.facts_extracted;
        total.triples_linked += one.triples_linked;
    }
    Ok(total)
}

async fn consolidate_one_bank(db_path: &Path, bank_name: &str, config: &MnemopiConfig) -> Result<SleepOutcome> {
    let mut outcome = SleepOutcome::default();
    let now = now_rfc3339();
    let promoted_rows: Vec<(String, String, String, Option<String>, String, String)> = {
        let conn = schema::open_beam_db(db_path)?;
        let mut stmt = conn.prepare(
            r#"
            SELECT id, content, embed_text, context, tags_json, veracity
            FROM working_memory
            WHERE promoted_at IS NULL AND invalidated_at IS NULL
            ORDER BY created_at ASC
            LIMIT 64
            "#,
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        rows.flatten().collect()
    };

    if promoted_rows.is_empty() {
        return Ok(outcome);
    }

    let mut episode_pairs: Vec<PromotedEpisode> = Vec::new();
    {
        let conn = schema::open_beam_db(db_path)?;
        let tx = conn.unchecked_transaction()?;
        for (wm_id, content, embed_text, context, tags_json, veracity) in &promoted_rows {
            let ep_id = format!("ep_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            tx.execute(
                r#"
                INSERT INTO episodic_memory
                    (id, bank, content, embed_text, context, tags_json, veracity, tier, access_count, source_working_id, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'TIER1', 0, ?8, ?9, ?9)
                "#,
                params![ep_id, bank_name, content, embed_text, context, tags_json, veracity, wm_id, now],
            )?;
            // Copy any existing embeddings over to the new episode id.
            tx.execute(
                r#"
                INSERT OR IGNORE INTO memory_embeddings (memory_id, memory_kind, model_id, dim, vector, updated_at)
                SELECT ?1, 'episodic', model_id, dim, vector, ?2
                FROM memory_embeddings
                WHERE memory_id = ?3
                "#,
                params![ep_id, now, wm_id],
            )?;
            tx.execute(
                "UPDATE working_memory SET promoted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![wm_id, now],
            )?;
            let tags: Vec<String> = serde_json::from_str(tags_json).unwrap_or_else(|_| Vec::new());
            episode_pairs.push(PromotedEpisode {
                id: ep_id,
                content: content.clone(),
                tags,
            });
            outcome.promoted += 1;
        }

        // Age unaccessed older TIER1 episodes beyond the 50 most recent to TIER2, and >200 to TIER3.
        tx.execute(
            r#"
            UPDATE episodic_memory SET tier = 'TIER2'
            WHERE tier = 'TIER1' AND access_count = 0
              AND id NOT IN (SELECT id FROM episodic_memory ORDER BY updated_at DESC LIMIT 50)
            "#,
            [],
        )?;
        tx.execute(
            r#"
            UPDATE episodic_memory SET tier = 'TIER3'
            WHERE tier = 'TIER2' AND access_count = 0
              AND id NOT IN (SELECT id FROM episodic_memory ORDER BY updated_at DESC LIMIT 200)
            "#,
            [],
        )?;

        if config.proactive_linking {
            outcome.triples_linked += link_shared_tags(&tx, bank_name, &episode_pairs, &now)?;
        }
        tx.commit()?;
    }

    // Optional LLM fact extraction (`smol` / `remote` / `none`).
    if !matches!(config.llm_mode, MnemopiLlmMode::None) && !episode_pairs.is_empty() {
        let mut body = String::new();
        for episode in &episode_pairs {
            body.push_str(&format!("[{}] {}\n\n", episode.id, episode.content));
        }
        // The `memory` workload key (`[agents] memory_model`) wins over the
        // `aux` role that fills in when it is unset, and `inherit` keeps the
        // active session model exactly as it does for the sidecar.
        let memory_model = crate::config::config()
            .agents
            .memory_model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case("inherit"))
            .map(ToString::to_string);
        let llm_res = match config.llm_mode {
            MnemopiLlmMode::Smol => {
                llm::complete_text(memory_model.as_deref(), ModelRole::Aux, EXTRACT_FACTS_SYSTEM, &body).await
            }
            MnemopiLlmMode::Remote => {
                if let (Some(base_url), Some(model)) = (config.llm_base_url.as_deref(), config.llm_model.as_deref()) {
                    llm::complete_remote_openai_chat(
                        base_url,
                        config.llm_api_key.as_deref(),
                        model,
                        EXTRACT_FACTS_SYSTEM,
                        &body,
                        30_000,
                    )
                    .await
                } else {
                    Err(anyhow::anyhow!("mnemopi remote llm_base_url/llm_model not configured"))
                }
            }
            MnemopiLlmMode::None => unreachable!(),
        };

        if let Ok(raw_text) = llm_res
            && let Ok(val) = llm::extract_json_value(&raw_text)
            && let Ok(payload) = serde_json::from_value::<ExtractionPayloadJson>(val)
        {
            let conn = schema::open_beam_db(db_path)?;
            let tx = conn.unchecked_transaction()?;
            for fact in payload.facts {
                let subj = redact_memory_secrets(fact.subject.trim());
                let pred = redact_memory_secrets(fact.predicate.trim());
                let obj = redact_memory_secrets(fact.object.trim());
                if subj.is_empty() || pred.is_empty() || obj.is_empty() {
                    continue;
                }
                let source_ep =
                    resolve_fact_episode(Some(fact.episode_id.as_str()), &subj, &pred, &obj, &episode_pairs);
                let content = if fact.content.trim().is_empty() {
                    format!("{subj} {pred} {obj}")
                } else {
                    redact_memory_secrets(fact.content.trim())
                };
                let fact_id = format!("fact_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                tx.execute(
                    r#"
                    INSERT INTO facts (id, bank, subject, predicate, object, content, veracity, source_episode_id, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'inferred', ?7, ?8)
                    "#,
                    params![fact_id, bank_name, subj, pred, obj, content, source_ep, now],
                )?;
                let triple_id = format!("tr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                tx.execute(
                    r#"
                    INSERT INTO triples (id, bank, subject, predicate, object, weight, source_id, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, 1.0, ?6, ?7)
                    "#,
                    params![triple_id, bank_name, subj, pred, obj, source_ep, now],
                )?;
                outcome.facts_extracted += 1;
                outcome.triples_linked += 1;
            }
            tx.commit()?;
        }
    }

    let conn = schema::open_beam_db(db_path)?;
    conn.execute(
        "INSERT INTO consolidation_log (bank, promoted_count, facts_extracted, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![bank_name, outcome.promoted as i64, outcome.facts_extracted as i64, now],
    )?;
    store::invalidate_query_cache(db_path);
    Ok(outcome)
}

/// Attribute an extracted fact to the episode that states it.
///
/// A fact keeps an LLM-claimed episode only when that ID is part of this
/// promotion batch. Otherwise it is linked only when its subject, predicate and
/// object all appear in exactly one episode. Unresolvable facts keep no source
/// instead of being pinned to the batch's first episode, which would let an
/// unrelated edit or delete cascade into them.
pub fn resolve_fact_episode<'a>(
    claimed: Option<&str>,
    subject: &str,
    predicate: &str,
    object: &str,
    episodes: &'a [PromotedEpisode],
) -> Option<&'a str> {
    if let Some(claimed) = claimed.map(str::trim).filter(|s| !s.is_empty())
        && let Some(episode) = episodes.iter().find(|episode| episode.id == claimed)
    {
        return Some(episode.id.as_str());
    }
    let parts: Vec<String> = [subject, predicate, object]
        .into_iter()
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut matches = episodes.iter().filter(|episode| {
        let hay = episode.content.to_ascii_lowercase();
        parts.iter().all(|part| hay.contains(part))
    });
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first.id.as_str())
}

fn link_shared_tags(
    conn: &rusqlite::Connection,
    bank_name: &str,
    episodes: &[PromotedEpisode],
    now: &str,
) -> Result<usize> {
    let mut by_tag: HashMap<String, Vec<&str>> = HashMap::new();
    for episode in episodes {
        for tag in &episode.tags {
            let norm = tag.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                by_tag.entry(norm).or_default().push(episode.id.as_str());
            }
        }
    }
    let mut created = 0usize;
    for (tag, ids) in by_tag {
        for pair in ids.windows(2) {
            let tid = format!("tr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            conn.execute(
                "INSERT INTO triples (id, bank, subject, predicate, object, weight, source_id, created_at) VALUES (?1, ?2, ?3, 'shares_tag', ?4, 0.8, ?5, ?6)",
                params![tid, bank_name, pair[0], tag, pair[1], now],
            )?;
            created += 1;
        }
    }
    Ok(created)
}
