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
    subject: String,
    predicate: String,
    object: String,
    #[serde(default)]
    content: String,
}

#[derive(Debug, Deserialize)]
struct ExtractionPayloadJson {
    #[serde(default)]
    facts: Vec<ExtractedFactJson>,
}

const EXTRACT_FACTS_SYSTEM: &str = r#"Extract durable atomic subject-predicate-object facts from the following promoted session episodes.
Respond with ONLY a valid JSON object:
{
  "facts": [
    { "subject": "...", "predicate": "...", "object": "...", "content": "Complete concise sentence" }
  ]
}
Never include credentials or secrets."#;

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

    let mut episode_pairs: Vec<(String, String, Vec<String>)> = Vec::new();
    {
        let conn = schema::open_beam_db(db_path)?;
        for (wm_id, content, embed_text, context, tags_json, veracity) in &promoted_rows {
            let ep_id = format!("ep_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            conn.execute(
                r#"
                INSERT INTO episodic_memory
                    (id, bank, content, embed_text, context, tags_json, veracity, tier, access_count, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'TIER1', 0, ?8, ?8)
                "#,
                params![ep_id, bank_name, content, embed_text, context, tags_json, veracity, now],
            )?;
            // Copy any existing embeddings over to the new episode id.
            conn.execute(
                r#"
                INSERT OR IGNORE INTO memory_embeddings (memory_id, memory_kind, model_id, dim, vector, updated_at)
                SELECT ?1, 'episodic', model_id, dim, vector, ?2
                FROM memory_embeddings
                WHERE memory_id = ?3
                "#,
                params![ep_id, now, wm_id],
            )?;
            conn.execute(
                "UPDATE working_memory SET promoted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![wm_id, now],
            )?;
            let tags: Vec<String> = serde_json::from_str(tags_json).unwrap_or_else(|_| Vec::new());
            episode_pairs.push((ep_id, content.clone(), tags));
            outcome.promoted += 1;
        }

        // Age unaccessed older TIER1 episodes beyond the 50 most recent to TIER2, and >200 to TIER3.
        conn.execute(
            r#"
            UPDATE episodic_memory SET tier = 'TIER2'
            WHERE tier = 'TIER1' AND access_count = 0
              AND id NOT IN (SELECT id FROM episodic_memory ORDER BY updated_at DESC LIMIT 50)
            "#,
            [],
        )?;
        conn.execute(
            r#"
            UPDATE episodic_memory SET tier = 'TIER3'
            WHERE tier = 'TIER2' AND access_count = 0
              AND id NOT IN (SELECT id FROM episodic_memory ORDER BY updated_at DESC LIMIT 200)
            "#,
            [],
        )?;

        if config.proactive_linking {
            outcome.triples_linked += link_shared_tags(&conn, bank_name, &episode_pairs, &now)?;
        }
    }

    // Optional LLM fact extraction (`smol` / `remote` / `none`).
    if !matches!(config.llm_mode, MnemopiLlmMode::None) && !episode_pairs.is_empty() {
        let mut body = String::new();
        for (ep_id, content, _) in &episode_pairs {
            body.push_str(&format!("[{ep_id}] {content}\n\n"));
        }
        let llm_res = match config.llm_mode {
            MnemopiLlmMode::Smol => llm::complete_text(None, ModelRole::Aux, EXTRACT_FACTS_SYSTEM, &body).await,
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
            let source_ep = episode_pairs.first().map(|(id, _, _)| id.as_str());
            for fact in payload.facts {
                let subj = redact_memory_secrets(fact.subject.trim());
                let pred = redact_memory_secrets(fact.predicate.trim());
                let obj = redact_memory_secrets(fact.object.trim());
                if subj.is_empty() || pred.is_empty() || obj.is_empty() {
                    continue;
                }
                let content = if fact.content.trim().is_empty() {
                    format!("{subj} {pred} {obj}")
                } else {
                    redact_memory_secrets(fact.content.trim())
                };
                let fact_id = format!("fact_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                conn.execute(
                    r#"
                    INSERT INTO facts (id, bank, subject, predicate, object, content, veracity, source_episode_id, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'inferred', ?7, ?8)
                    "#,
                    params![fact_id, bank_name, subj, pred, obj, content, source_ep, now],
                )?;
                let triple_id = format!("tr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                conn.execute(
                    r#"
                    INSERT INTO triples (id, bank, subject, predicate, object, weight, source_id, created_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, 1.0, ?6, ?7)
                    "#,
                    params![triple_id, bank_name, subj, pred, obj, source_ep, now],
                )?;
                outcome.facts_extracted += 1;
                outcome.triples_linked += 1;
            }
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

fn link_shared_tags(
    conn: &rusqlite::Connection,
    bank_name: &str,
    episodes: &[(String, String, Vec<String>)],
    now: &str,
) -> Result<usize> {
    let mut by_tag: HashMap<String, Vec<&str>> = HashMap::new();
    for (id, _, tags) in episodes {
        for tag in tags {
            let norm = tag.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                by_tag.entry(norm).or_default().push(id.as_str());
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
