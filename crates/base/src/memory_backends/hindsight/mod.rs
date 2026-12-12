//! Hindsight remote memory backend (`[memory] backend = "hindsight"`).

pub mod client;
pub mod mental_models;
pub mod outbox;

use crate::config::{HindsightConfig, HindsightScoping};
use crate::memory_backends::bank::{ProjectIdentity, git_remote_project_key, sanitize_label, short_sha256};
use crate::memory_backends::redact::{redact_memory_secrets, strip_memory_protocol_tags};
use crate::memory_backends::types::{MemoryCommandReply, RecallHit, RetainItem};
use anyhow::{Result, bail};
use client::{HindsightApi, MentalModelRecord};
use outbox::HindsightOutbox;
use serde_json::json;

const HINDSIGHT_INSTRUCTIONS: &str = r#"# Memory (Hindsight)
You have persistent remote Hindsight memory (`recall`, `retain`, `reflect`).
- `recall` searches stored memories in the active Hindsight bank.
- `retain` enqueues durable project/user memories into the local durable outbox and delivers them asynchronously.
- `reflect` synthesizes an answer from memories on the Hindsight server.
- Hindsight memories are not addressable by `memory://<id>`; use `recall` or `reflect` instead."#;

#[derive(Debug, Clone)]
pub struct HindsightBankScope {
    pub scoping: HindsightScoping,
    /// Resolved project identifier used for the tag or per-project bank suffix.
    pub project_key: String,
    pub bank_id: String,
    pub project_tag: Option<String>,
    pub retain_tags: Vec<String>,
    pub recall_tags: Vec<String>,
    pub recall_tags_match: Option<&'static str>,
}

/// Default project identifier: the git `origin` remote when the checkout has one
/// (the same value on every device that cloned the same repository), otherwise
/// the path-derived `<label>-<hash>` slug, which never collides with a second
/// project that shares a folder name.
pub fn default_project_key(identity: &ProjectIdentity) -> String {
    git_remote_project_key(&identity.primary_root).unwrap_or_else(|| identity.bank_slug.clone())
}

/// Canonicalize an explicitly mapped project identifier. Values already in the
/// safe alphabet are used as-is; anything else gains a hash suffix so two distinct
/// mappings can never collapse into one tag or bank.
fn explicit_project_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let safe = !lower.is_empty()
        && lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !lower.starts_with('-')
        && !lower.starts_with('.');
    if safe {
        lower
    } else {
        format!("{}-{}", sanitize_label(trimmed), short_sha256(trimmed, 8))
    }
}

impl HindsightBankScope {
    pub fn resolve(identity: &ProjectIdentity, config: &HindsightConfig) -> Self {
        let base_raw = config
            .bank_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("omp");
        let base = match config
            .bank_id_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(prefix) => format!("{}-{}", sanitize_label(prefix), sanitize_label(base_raw)),
            None => sanitize_label(base_raw),
        };
        let default_key = default_project_key(identity);
        let project_key = config
            .project_ids
            .get(&default_key)
            .map(|raw| explicit_project_key(raw))
            .unwrap_or(default_key);
        match config.scoping {
            HindsightScoping::PerProjectTagged => {
                let ptag = format!("project:{project_key}");
                Self {
                    scoping: config.scoping,
                    project_key,
                    bank_id: base,
                    project_tag: Some(ptag.clone()),
                    retain_tags: vec![ptag.clone()],
                    recall_tags: vec![ptag],
                    recall_tags_match: Some("any"),
                }
            }
            HindsightScoping::PerProject => Self {
                scoping: config.scoping,
                bank_id: format!("{base}-{project_key}"),
                project_key,
                project_tag: None,
                retain_tags: Vec::new(),
                recall_tags: Vec::new(),
                recall_tags_match: None,
            },
            HindsightScoping::Global => Self {
                scoping: config.scoping,
                project_key,
                bank_id: base,
                project_tag: None,
                retain_tags: Vec::new(),
                recall_tags: Vec::new(),
                recall_tags_match: None,
            },
        }
    }

    pub fn tags_for_retain(
        &self,
        config: &HindsightConfig,
        item_tags: &[String],
        scope: Option<&str>,
    ) -> Result<Vec<String>> {
        let wants_global = scope.is_some_and(|s| s.trim().eq_ignore_ascii_case("global"));
        if wants_global && !config.allows_global_scope() && self.scoping != HindsightScoping::Global {
            bail!(
                "Global scope writes require `hindsight.scoping = \"per-project-tagged\"` with `hindsight.global_scope = true` (or `scoping = \"global\"`)."
            );
        }
        let mut tags = Vec::new();
        if !wants_global {
            tags.extend(self.retain_tags.iter().cloned());
        }
        tags.extend(item_tags.iter().cloned());
        tags.sort();
        tags.dedup();
        Ok(tags)
    }
}

pub fn developer_instructions(cached_models: &[MentalModelRecord], config: &HindsightConfig) -> String {
    let mut out = HINDSIGHT_INSTRUCTIONS.to_string();
    if config.mental_models_enabled
        && let Some(block) =
            mental_models::render_mental_models_block(cached_models, config.mental_model_max_render_chars)
    {
        out.push_str("\n\n");
        out.push_str(&block);
    }
    out
}

pub fn format_recalled_memories_block(hits: &[RecallHit]) -> Option<String> {
    if hits.is_empty() {
        return None;
    }
    let mut out = String::from("<memories>\n");
    for hit in hits {
        out.push_str(&format!("- [{}] {}\n", hit.kind, hit.content));
    }
    out.push_str("</memories>");
    Some(out)
}

/// Ensure bank exists and optionally auto-seed & fetch initial mental models.
pub async fn bootstrap_session(identity: &ProjectIdentity, config: &HindsightConfig) -> Result<Vec<MentalModelRecord>> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    if let Err(err) = api
        .ensure_bank(
            &scope.bank_id,
            config.bank_mission.as_deref(),
            config.retain_mission.as_deref(),
        )
        .await
    {
        crate::logging::debug(&format!(
            "hindsight::bootstrap_session: ensure_bank({}) failed: {err}",
            scope.bank_id
        ));
    }
    if !config.mental_models_enabled {
        return Ok(Vec::new());
    }
    if config.mental_model_auto_seed {
        let (_, models) = mental_models::ensure_seeded(&api, &scope, config).await?;
        Ok(models)
    } else {
        let models = api.list_mental_models(&scope.bank_id, "content").await?;
        Ok(mental_models::filter_models_for_scope(models, &scope))
    }
}

/// Persist `items` to the durable outbox without touching the network.
///
/// Callers that must not lose input when the server is slow or unreachable (the
/// automatic transcript retain, for example) advance their cursor once this
/// returns and schedule [`drain_pending`] separately.
pub fn enqueue_items(
    identity: &ProjectIdentity,
    config: &HindsightConfig,
    items: &[RetainItem],
) -> Result<Vec<String>> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let outbox = HindsightOutbox::for_destination(api.api_url(), &scope.bank_id)?;
    let mut ids = Vec::new();
    for item in items {
        let clean = strip_memory_protocol_tags(item.content.trim());
        if clean.is_empty() {
            continue;
        }
        let tags = scope.tags_for_retain(config, &item.tags, item.scope.as_deref())?;
        let ctx = item.context.as_deref().unwrap_or(config.retain_context.as_str());
        let ev = outbox.enqueue(&clean, Some(ctx), tags)?;
        ids.push(ev.id);
    }
    Ok(ids)
}

/// Drain this project's durable outbox. Concurrent drainers (other sessions,
/// other processes) take turns on the destination lock instead of re-sending the
/// same events; a contended call reports the remaining events as deferred.
pub async fn drain_pending(identity: &ProjectIdentity, config: &HindsightConfig) -> Result<outbox::OutboxDrainOutcome> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let outbox = HindsightOutbox::for_destination(api.api_url(), &scope.bank_id)?;
    outbox.drain(&api, &scope.bank_id, false).await
}

/// Enqueue items into the durable outbox and immediately attempt a drain.
pub async fn retain_items(
    identity: &ProjectIdentity,
    config: &HindsightConfig,
    items: &[RetainItem],
) -> Result<(Vec<String>, outbox::OutboxDrainOutcome)> {
    let ids = enqueue_items(identity, config, items)?;
    let drain = drain_pending(identity, config).await?;
    Ok((ids, drain))
}

pub async fn recall(identity: &ProjectIdentity, config: &HindsightConfig, query: &str) -> Result<Vec<RecallHit>> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    // Auto-recall may send recent conversation turns, so strip injected memory
    // protocol blocks and redact secrets before the query leaves the process.
    let sanitized_query = redact_memory_secrets(&strip_memory_protocol_tags(query));
    let clipped_query: String = sanitized_query
        .chars()
        .take(config.recall_max_query_chars.max(64))
        .collect();
    if clipped_query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let raw = api
        .recall(client::HindsightRecallRequest {
            bank_id: &scope.bank_id,
            query: &clipped_query,
            types: &config.recall_types,
            max_tokens: config.recall_max_tokens,
            budget: config.recall_budget,
            tags: &scope.recall_tags,
            tags_match: scope.recall_tags_match,
        })
        .await?;
    Ok(raw
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let id = if item.id.trim().is_empty() {
                format!("hs_{idx}")
            } else {
                item.id
            };
            let kind = if item.memory_type.trim().is_empty() {
                "world".to_string()
            } else {
                item.memory_type
            };
            RecallHit {
                id,
                kind,
                bank: scope.bank_id.clone(),
                preview: item.content.clone(),
                content: item.content,
                clipped: false,
                score: item.score,
                tags: item.tags,
                veracity: None,
                created_at: None,
            }
        })
        .collect())
}

pub async fn reflect(
    identity: &ProjectIdentity,
    config: &HindsightConfig,
    query: &str,
    context: Option<&str>,
) -> Result<String> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let query = redact_memory_secrets(&strip_memory_protocol_tags(query));
    let context = context.map(|text| redact_memory_secrets(&strip_memory_protocol_tags(text)));
    api.reflect(
        &scope.bank_id,
        &query,
        context.as_deref(),
        config.recall_budget,
        &scope.recall_tags,
        scope.recall_tags_match,
    )
    .await
}

pub async fn stats(identity: &ProjectIdentity, config: &HindsightConfig) -> Result<MemoryCommandReply> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let outbox = HindsightOutbox::for_destination(api.api_url(), &scope.bank_id)?;
    let counts = outbox.counts();
    let list_res = api.list_memories(&scope.bank_id, 5).await;
    let reachable = list_res.is_ok();
    let remote_total = match list_res.as_ref() {
        Ok(v) => v
            .get("total")
            .and_then(|n| n.as_u64())
            .or_else(|| v.get("items").and_then(|a| a.as_array()).map(|a| a.len() as u64)),
        Err(_) => None,
    };
    let msg = format!(
        "Hindsight stats (bank: {}, scoping: {}, project key: {}):\n- api_url: {}\n- server reachable: {}\n- remote memories: {}\n- outbox pending: {}, quarantined: {}",
        scope.bank_id,
        scope.scoping.as_str(),
        scope.project_key,
        api.api_url(),
        reachable,
        remote_total
            .map(|n| n.to_string())
            .unwrap_or_else(|| "unavailable".to_string()),
        counts.pending,
        counts.quarantined
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "hindsight",
            "bank": scope.bank_id,
            "scoping": scope.scoping.as_str(),
            "project_key": scope.project_key,
            "api_url": api.api_url(),
            "reachable": reachable,
            "remote_total": remote_total,
            "outbox": counts,
        }),
        msg,
    ))
}

pub async fn diagnose(identity: &ProjectIdentity, config: &HindsightConfig) -> Result<MemoryCommandReply> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let outbox = HindsightOutbox::for_destination(api.api_url(), &scope.bank_id)?;
    let counts = outbox.counts();
    let health = api.list_memories(&scope.bank_id, 1).await;
    let (ok, err_text) = match health {
        Ok(_) => (true, None),
        Err(err) => (false, Some(redact_memory_secrets(&err.to_string()))),
    };
    let msg = format!(
        "Hindsight diagnose (bank: {}):\n- api_url: {}\n- token configured: {}\n- scoping: {}\n- project key: {}\n- reachable: {}\n- outbox dir: {} (pending={}, quarantined={})\n- error: {}",
        scope.bank_id,
        api.api_url(),
        config.api_token.as_deref().is_some_and(|t| !t.trim().is_empty()),
        scope.scoping.as_str(),
        scope.project_key,
        ok,
        outbox.dir().display(),
        counts.pending,
        counts.quarantined,
        err_text.as_deref().unwrap_or("none")
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "hindsight",
            "bank": scope.bank_id,
            "project_key": scope.project_key,
            "api_url": api.api_url(),
            "reachable": ok,
            "outbox": counts,
            "error": err_text,
        }),
        msg,
    ))
}

pub async fn sync_now(
    identity: &ProjectIdentity,
    config: &HindsightConfig,
    transcript: Option<&str>,
) -> Result<MemoryCommandReply> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let outbox = HindsightOutbox::for_destination(api.api_url(), &scope.bank_id)?;
    let mut enqueued = 0usize;
    if let Some(raw) = transcript.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = strip_memory_protocol_tags(raw);
        if !clean.is_empty() {
            let mut tags = scope.retain_tags.clone();
            tags.extend(config.conversation_tags.iter().cloned());
            let _queued = outbox.enqueue(&clean, Some(&config.retain_context), tags)?;
            enqueued = 1;
        }
    }
    let drain = outbox.drain(&api, &scope.bank_id, true).await?;
    let msg = format!(
        "Hindsight sync complete: enqueued={enqueued}, sent={}, quarantined={}, deferred={}, pending_remaining={}.",
        drain.sent, drain.quarantined, drain.deferred, drain.pending_remaining
    );
    Ok(MemoryCommandReply::ok(
        json!({
            "backend": "hindsight",
            "enqueued": enqueued,
            "sent": drain.sent,
            "quarantined": drain.quarantined,
            "deferred": drain.deferred,
            "pending_remaining": drain.pending_remaining,
        }),
        msg,
    ))
}

/// Flush pending outbox without deleting the remote Hindsight bank (per omp contract).
pub async fn flush_for_clear(
    identity: &ProjectIdentity,
    config: &HindsightConfig,
) -> Result<outbox::OutboxDrainOutcome> {
    let scope = HindsightBankScope::resolve(identity, config);
    let api = HindsightApi::from_config(config);
    let outbox = HindsightOutbox::for_destination(api.api_url(), &scope.bank_id)?;
    outbox.drain(&api, &scope.bank_id, true).await
}
