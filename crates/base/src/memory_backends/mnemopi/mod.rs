//! Mnemopi local SQLite searchable memory backend (`[memory] backend = "mnemopi"`).

pub mod consolidate;
pub mod recall;
pub mod schema;
pub mod static_embed;
pub mod store;

use crate::config::{MnemopiConfig, ModelRole};
use crate::memory_backends::bank::{ProjectIdentity, truncate_to_token_budget};
use crate::memory_backends::llm;
use crate::memory_backends::types::{MemoryCommandReply, RecallHit, RetainItem};
use anyhow::Result;
use serde_json::json;

const MNEMOPI_INSTRUCTIONS: &str = r#"# Memory (Mnemopi)
You have persistent local SQLite searchable memory (`recall`, `retain`, `reflect`, `memory_edit`, and `read memory://<id>`).
- `recall` returns clipped previews (500 chars) with entry IDs. Read full entries with `read memory://<id>` (returns YAML frontmatter + full body) before updating.
- `retain` saves durable project/user memories.
- `memory_edit` supports `update`, `forget`, and `invalidate` on working, episodic, and `fact` entries. Editing or forgetting a working entry also updates or removes the episodic copies promoted from it and the facts and graph links extracted from them; facts carry no tags.
- Never store secrets, tokens, or passwords."#;

pub fn developer_instructions() -> &'static str {
    MNEMOPI_INSTRUCTIONS
}

pub fn format_recalled_memories_block(hits: &[RecallHit], token_limit: usize) -> Option<String> {
    if hits.is_empty() {
        return None;
    }
    let mut buf = String::from("<memories>\n");
    for hit in hits {
        buf.push_str(&format!(
            "- [{} | {} | {}] {}\n",
            hit.id, hit.kind, hit.bank, hit.preview
        ));
    }
    buf.push_str("</memories>");
    Some(truncate_to_token_budget(&buf, token_limit.max(256)))
}

/// Synthesize recalled memories for the `reflect` tool.
pub async fn reflect(
    banks: &schema::ResolvedMnemopiBanks,
    config: &MnemopiConfig,
    session_id: &str,
    query: &str,
    context: Option<&str>,
) -> Result<(String, Vec<RecallHit>)> {
    let hits = recall::recall(banks, config, session_id, query, Some(config.recall_limit.max(8))).await?;
    if hits.is_empty() {
        return Ok(("No relevant memories found in mnemopi.".to_string(), hits));
    }
    let mut evidence = String::new();
    for hit in &hits {
        evidence.push_str(&format!("- [{} | {}] {}\n", hit.id, hit.kind, hit.content));
    }
    let user_prompt = match context.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ctx) => format!("Question: {query}\nAdditional context: {ctx}\n\nStored memories:\n{evidence}"),
        None => format!("Question: {query}\n\nStored memories:\n{evidence}"),
    };
    let system = "Synthesize a concise, factual answer strictly grounded in the stored memories provided. Cite memory IDs in brackets when relevant.";
    match llm::complete_text(None, ModelRole::Aux, system, &user_prompt).await {
        Ok(synthesis) if !synthesis.trim().is_empty() => Ok((synthesis.trim().to_string(), hits)),
        _ => Ok((format!("Relevant memories:\n{evidence}"), hits)),
    }
}

pub fn stats(identity: &ProjectIdentity, config: &MnemopiConfig) -> Result<MemoryCommandReply> {
    let banks = schema::ResolvedMnemopiBanks::resolve(identity, config)?;
    let mut bank_rows = Vec::new();
    let mut lines = vec![format!("Mnemopi stats (scoping: {}):", banks.scoping.as_str())];
    for (name, path) in banks.read_targets() {
        let exists = path.exists();
        let (working, episodic, facts, embeddings, triples) = if exists {
            let conn = schema::open_beam_db(path)?;
            (
                count_table(
                    &conn,
                    "SELECT COUNT(*) FROM working_memory WHERE invalidated_at IS NULL",
                ),
                count_table(
                    &conn,
                    "SELECT COUNT(*) FROM episodic_memory WHERE invalidated_at IS NULL",
                ),
                count_table(&conn, "SELECT COUNT(*) FROM facts"),
                count_table(&conn, "SELECT COUNT(*) FROM memory_embeddings"),
                count_table(&conn, "SELECT COUNT(*) FROM triples"),
            )
        } else {
            (0, 0, 0, 0, 0)
        };
        lines.push(format!(
            "- bank '{name}' ({}): working={working}, episodic={episodic}, facts={facts}, embeddings={embeddings}, triples={triples}",
            path.display()
        ));
        bank_rows.push(json!({
            "bank": name,
            "path": path,
            "exists": exists,
            "working": working,
            "episodic": episodic,
            "facts": facts,
            "embeddings": embeddings,
            "triples": triples,
        }));
    }
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "mnemopi",
            "scoping": banks.scoping.as_str(),
            "banks": bank_rows,
        }),
        lines.join("\n"),
    ))
}

pub fn diagnose(identity: &ProjectIdentity, config: &MnemopiConfig, session_id: &str) -> Result<MemoryCommandReply> {
    let banks = schema::ResolvedMnemopiBanks::resolve(identity, config)?;
    let embedder = store::MnemopiEmbedder::from_config(config);
    let embed_model = embedder
        .model_id()
        .unwrap_or_else(|| "disabled (FTS5 only)".to_string());
    let embed_warned = store::session_had_embedding_warning(session_id);
    let mut integrity_ok = true;
    let mut checks = Vec::new();
    for (name, path) in banks.read_targets() {
        let status = if path.exists() {
            match schema::open_beam_db(path).and_then(|conn| {
                conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                    .map_err(Into::into)
            }) {
                Ok(res) => {
                    if res != "ok" {
                        integrity_ok = false;
                    }
                    res
                }
                Err(err) => {
                    integrity_ok = false;
                    format!("error: {err}")
                }
            }
        } else {
            "uninitialized (will create on first write)".to_string()
        };
        checks.push(json!({ "bank": name, "path": path, "integrity": status }));
    }
    let lines = [
        format!("Mnemopi diagnose (scoping: {}):", banks.scoping.as_str()),
        format!("- embeddings: {embed_model} (session_fallback_warned={embed_warned})"),
        format!("- llm_mode: {}", config.llm_mode.as_str()),
        format!("- polyphonic_recall: {}", config.polyphonic_recall),
        format!("- enhanced_recall: {}", config.enhanced_recall),
        format!("- integrity_ok: {integrity_ok}"),
    ];
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "mnemopi",
            "scoping": banks.scoping.as_str(),
            "embedding_model": embed_model,
            "embedding_fallback_warned": embed_warned,
            "llm_mode": config.llm_mode.as_str(),
            "integrity_ok": integrity_ok,
            "checks": checks,
        }),
        lines.join("\n"),
    ))
}

pub async fn sync_now(
    identity: &ProjectIdentity,
    config: &MnemopiConfig,
    session_id: &str,
    pending_transcript: Option<&str>,
) -> Result<MemoryCommandReply> {
    let banks = schema::ResolvedMnemopiBanks::resolve(identity, config)?;
    let mut retained = 0usize;
    if let Some(text) = pending_transcript.map(str::trim).filter(|s| !s.is_empty()) {
        let item = RetainItem {
            content: text.to_string(),
            context: Some("session_sync".to_string()),
            tags: vec!["conversation".to_string()],
            scope: None,
            veracity: Some("stated".to_string()),
        };
        retained = store::retain_items(&banks, config, session_id, &[item], 0).await?.len();
    }
    let sleep = consolidate::run_sleep_consolidation(&banks, config).await?;
    let msg = format!(
        "Mnemopi sync complete: retained={retained}, promoted={}, facts_extracted={}, triples_linked={}.",
        sleep.promoted, sleep.facts_extracted, sleep.triples_linked
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "mnemopi",
            "retained": retained,
            "promoted": sleep.promoted,
            "facts_extracted": sleep.facts_extracted,
            "triples_linked": sleep.triples_linked,
        }),
        msg,
    )
    .with_refresh())
}

pub fn clear(identity: &ProjectIdentity, config: &MnemopiConfig) -> Result<MemoryCommandReply> {
    let banks = schema::ResolvedMnemopiBanks::resolve(identity, config)?;
    let (target_name, target_path) = banks.write_target(None)?;
    if target_path.exists() {
        let conn = schema::open_beam_db(target_path)?;
        conn.execute_batch(
            r#"
            DELETE FROM working_memory;
            DELETE FROM episodic_memory;
            DELETE FROM facts;
            DELETE FROM memory_embeddings;
            DELETE FROM embedding_refusals;
            DELETE FROM annotations;
            DELETE FROM triples;
            DELETE FROM consolidation_log;
            "#,
        )?;
        store::invalidate_query_cache(target_path);
    }
    Ok(MemoryCommandReply::ok(
        json!({ "backend": "mnemopi", "bank": target_name, "cleared": true }),
        format!("Cleared mnemopi bank '{target_name}'."),
    )
    .with_refresh())
}

fn count_table(conn: &rusqlite::Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0)
}
