//! Hindsight built-in mental model seeding, water-fill prompt rendering,
//! LCS history diffing, and `/memory mm` subcommands.

use super::HindsightBankScope;
use super::client::{HindsightApi, MentalModelRecord, MentalModelTrigger};
use crate::config::{HindsightConfig, HindsightScoping};
use crate::memory_backends::bank::sanitize_label;
use crate::memory_backends::types::MemoryCommandReply;
use anyhow::{Result, bail};
use serde_json::json;
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct BuiltinSeedSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub source_query: &'static str,
    pub project_tagged: bool,
    pub scopes: &'static [HindsightScoping],
}

pub const BUILTIN_SEEDS: &[BuiltinSeedSpec] = &[
    BuiltinSeedSpec {
        id: "user-preferences",
        name: "User Preferences",
        source_query: "What does the user prefer in coding style, tooling, communication, and review? Capture only durable preferences expressed across sessions, not one-off requests.",
        project_tagged: false,
        scopes: &[
            HindsightScoping::Global,
            HindsightScoping::PerProject,
            HindsightScoping::PerProjectTagged,
        ],
    },
    BuiltinSeedSpec {
        id: "project-conventions",
        name: "Project Conventions",
        source_query: "What are this project's conventions for code style, build, testing, release, and pull-request review? Only include conventions that are explicit in the project (settings, scripts, contributor docs, repeatedly enforced in review).",
        project_tagged: true,
        scopes: &[HindsightScoping::PerProject, HindsightScoping::PerProjectTagged],
    },
    BuiltinSeedSpec {
        id: "project-decisions",
        name: "Project Decisions",
        source_query: "What durable architectural or product decisions have been made for this project, and what rationale or trade-offs were recorded? Include only decisions that are stable across sessions; exclude transient plans, unresolved ideas, and active task state.",
        project_tagged: true,
        scopes: &[HindsightScoping::PerProject, HindsightScoping::PerProjectTagged],
    },
];

#[derive(Debug, Clone)]
pub struct ResolvedSeed {
    pub id: String,
    pub bare_id: Option<String>,
    pub name: String,
    pub source_query: String,
    pub tags: Vec<String>,
    pub max_tokens: usize,
    pub trigger: MentalModelTrigger,
}

pub fn resolve_seeds_for_scope(scope: &HindsightBankScope, config: &HindsightConfig) -> Vec<ResolvedSeed> {
    let max_tokens = config.effective_mental_model_max_tokens();
    let mut out = Vec::new();
    for spec in BUILTIN_SEEDS {
        if !spec.scopes.contains(&scope.scoping) {
            continue;
        }
        let tags = if spec.project_tagged {
            scope.retain_tags.clone()
        } else {
            Vec::new()
        };
        let (id, bare_id) = if scope.scoping == HindsightScoping::PerProjectTagged
            && spec.project_tagged
            && let Some(first_tag) = tags.first()
        {
            let suffix = sanitize_label(first_tag.strip_prefix("project:").unwrap_or(first_tag));
            (format!("{}-{suffix}", spec.id), Some(spec.id.to_string()))
        } else {
            (spec.id.to_string(), None)
        };
        out.push(ResolvedSeed {
            id,
            bare_id,
            name: spec.name.to_string(),
            source_query: spec.source_query.to_string(),
            tags,
            max_tokens,
            trigger: MentalModelTrigger {
                mode: "delta".to_string(),
                refresh_after_consolidation: true,
                full_refresh_cron: Some("0 3 * * 0".to_string()),
            },
        });
    }
    out
}

/// Create-only auto-seed of missing built-in mental models for the active scope.
pub async fn ensure_seeded(
    api: &HindsightApi,
    scope: &HindsightBankScope,
    config: &HindsightConfig,
) -> Result<(usize, Vec<MentalModelRecord>)> {
    let existing = api.list_mental_models(&scope.bank_id, "content").await?;
    let existing_ids: HashSet<&str> = existing.iter().map(|m| m.id.as_str()).collect();
    let seeds = resolve_seeds_for_scope(scope, config);
    let mut created = 0usize;
    for seed in seeds {
        let bare_matches = seed
            .bare_id
            .as_deref()
            .is_some_and(|bare| existing.iter().any(|m| m.id == bare && m.tags == seed.tags));
        if existing_ids.contains(seed.id.as_str()) || bare_matches {
            continue;
        }
        api.create_mental_model(super::client::CreateMentalModelRequest {
            bank_id: &scope.bank_id,
            id: &seed.id,
            name: &seed.name,
            source_query: &seed.source_query,
            tags: &seed.tags,
            max_tokens: seed.max_tokens,
            trigger: Some(&seed.trigger),
        })
        .await?;
        created += 1;
    }
    let final_list = if created > 0 {
        api.list_mental_models(&scope.bank_id, "content").await?
    } else {
        existing
    };
    Ok((created, filter_models_for_scope(final_list, scope)))
}

pub fn filter_models_for_scope(models: Vec<MentalModelRecord>, scope: &HindsightBankScope) -> Vec<MentalModelRecord> {
    if scope.scoping != HindsightScoping::PerProjectTagged {
        return models;
    }
    let project_tag = scope.project_tag.as_deref();
    models
        .into_iter()
        .filter(|m| {
            let model_project_tags: Vec<&str> = m
                .tags
                .iter()
                .map(String::as_str)
                .filter(|t| t.starts_with("project:"))
                .collect();
            if model_project_tags.is_empty() {
                true
            } else {
                project_tag.is_some_and(|pt| model_project_tags.contains(&pt))
            }
        })
        .collect()
}

/// Fair water-fill budget rendering of mental models into `<mental_models>...</mental_models>`.
pub fn render_mental_models_block(models: &[MentalModelRecord], max_render_chars: usize) -> Option<String> {
    let non_empty: Vec<&MentalModelRecord> = models.iter().filter(|m| !m.content.trim().is_empty()).collect();
    if non_empty.is_empty() || max_render_chars == 0 {
        return None;
    }
    let lengths: Vec<usize> = non_empty.iter().map(|m| m.content.trim().chars().count()).collect();
    let per_model_caps = waterfill_caps(&lengths, max_render_chars.saturating_sub(128));
    let mut out = String::from("<mental_models>\n");
    for (model, cap) in non_empty.iter().zip(per_model_caps.iter()) {
        let title = if model.name.trim().is_empty() {
            model.id.as_str()
        } else {
            model.name.as_str()
        };
        let body = clip_chars(model.content.trim(), *cap);
        let body = crate::memory_backends::redact::quote_memory_protocol_tags(&body);
        out.push_str(&format!("## {title} ({})\n{body}\n\n", model.id));
    }
    out.push_str("</mental_models>");
    Some(out)
}

fn waterfill_caps(lengths: &[usize], total_budget: usize) -> Vec<usize> {
    let n = lengths.len();
    if n == 0 {
        return Vec::new();
    }
    let sum: usize = lengths.iter().sum();
    if sum <= total_budget {
        return lengths.to_vec();
    }
    let mut caps = vec![0usize; n];
    let mut active: Vec<usize> = (0..n).collect();
    let mut remaining = total_budget;
    while !active.is_empty() && remaining > 0 {
        let share = (remaining / active.len()).max(1);
        let mut next_active = Vec::new();
        let mut progressed = false;
        for idx in active {
            let need = lengths[idx].saturating_sub(caps[idx]);
            let grant = need.min(share).min(remaining);
            caps[idx] += grant;
            remaining = remaining.saturating_sub(grant);
            if grant > 0 {
                progressed = true;
            }
            if caps[idx] < lengths[idx] {
                next_active.push(idx);
            }
        }
        if !progressed {
            break;
        }
        active = next_active;
    }
    caps
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}...", &text[..idx]),
        None => text.to_string(),
    }
}

/// Compute a unified-style LCS line diff between two versions of a mental model.
pub fn lcs_line_diff(old_text: &str, new_text: &str) -> String {
    let a: Vec<&str> = old_text.lines().collect();
    let b: Vec<&str> = new_text.lines().collect();
    let (m, n) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            out.push(format!("  {}", a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(format!("- {}", a[i]));
            i += 1;
        } else {
            out.push(format!("+ {}", b[j]));
            j += 1;
        }
    }
    while i < m {
        out.push(format!("- {}", a[i]));
        i += 1;
    }
    while j < n {
        out.push(format!("+ {}", b[j]));
        j += 1;
    }
    out.join("\n")
}

/// Dispatch `/memory mm <list|show|refresh|history|seed|delete|reload>`.
pub async fn handle_mm_command(
    api: &HindsightApi,
    scope: &HindsightBankScope,
    config: &HindsightConfig,
    subargs: &[String],
) -> Result<(MemoryCommandReply, Option<Vec<MentalModelRecord>>)> {
    let sub = subargs.first().map(|s| s.trim().to_ascii_lowercase());
    match sub.as_deref() {
        None | Some("list") => {
            let models = filter_models_for_scope(api.list_mental_models(&scope.bank_id, "metadata").await?, scope);
            if models.is_empty() {
                return Ok((
                    MemoryCommandReply::ok(
                        json!({ "backend": "hindsight", "bank": scope.bank_id, "models": [] }),
                        format!("No mental models found in Hindsight bank '{}'.", scope.bank_id),
                    ),
                    None,
                ));
            }
            let mut lines = vec![format!("Hindsight mental models (bank: {}):", scope.bank_id)];
            for m in &models {
                let tags = if m.tags.is_empty() {
                    "global".to_string()
                } else {
                    m.tags.join(", ")
                };
                lines.push(format!("- {} ({}) [{}]", m.id, m.name, tags));
            }
            Ok((
                MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "bank": scope.bank_id, "models": models }),
                    lines.join("\n"),
                ),
                None,
            ))
        }
        Some("show") => {
            let Some(id) = subargs.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                bail!("Usage: /memory mm show <id>");
            };
            let model = api.get_mental_model(&scope.bank_id, id).await?;
            let msg = format!(
                "# {} ({})\nQuery: {}\nTags: {}\n\n{}",
                model.name,
                model.id,
                model.source_query,
                if model.tags.is_empty() {
                    "global".to_string()
                } else {
                    model.tags.join(", ")
                },
                if model.content.trim().is_empty() {
                    "(empty)"
                } else {
                    model.content.trim()
                }
            );
            Ok((MemoryCommandReply::ok(serde_json::to_value(&model)?, msg), None))
        }
        Some("refresh") => {
            if let Some(id) = subargs.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                let res = api.refresh_mental_model(&scope.bank_id, id).await?;
                return Ok((
                    MemoryCommandReply::ok(
                        json!({ "backend": "hindsight", "refreshed": [id], "result": res }),
                        format!("Refreshed mental model '{id}'."),
                    ),
                    None,
                ));
            }
            let models = filter_models_for_scope(api.list_mental_models(&scope.bank_id, "metadata").await?, scope);
            let mut refreshed = Vec::new();
            for m in &models {
                let _refresh_resp = api.refresh_mental_model(&scope.bank_id, &m.id).await?;
                refreshed.push(m.id.clone());
            }
            Ok((
                MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "refreshed": refreshed }),
                    format!("Refreshed {} mental model(s).", refreshed.len()),
                ),
                None,
            ))
        }
        Some("history") => {
            let Some(id) = subargs.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                bail!("Usage: /memory mm history <id>");
            };
            let history = api.get_mental_model_history(&scope.bank_id, id).await?;
            if history.is_empty() {
                return Ok((
                    MemoryCommandReply::ok(
                        json!({ "backend": "hindsight", "id": id, "history": [] }),
                        format!("No revision history for mental model '{id}'."),
                    ),
                    None,
                ));
            }
            let mut lines = vec![format!(
                "Mental model history for '{id}' ({} revisions):",
                history.len()
            )];
            for (idx, entry) in history.iter().enumerate() {
                let label = entry
                    .version
                    .map(|v| format!("v{v}"))
                    .unwrap_or_else(|| format!("#{}", idx + 1));
                let ts = entry.created_at.as_deref().unwrap_or("");
                lines.push(format!("\n--- {label} {ts} ---"));
                if idx == 0 {
                    lines.push(entry.content.clone());
                } else {
                    lines.push(lcs_line_diff(&history[idx - 1].content, &entry.content));
                }
            }
            Ok((
                MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "id": id, "history": history }),
                    lines.join("\n"),
                ),
                None,
            ))
        }
        Some("seed") => {
            let (created, models) = ensure_seeded(api, scope, config).await?;
            Ok((
                MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "created": created, "total": models.len() }),
                    format!(
                        "Seeded {created} missing built-in mental model(s) ({} total in scope).",
                        models.len()
                    ),
                )
                .with_refresh(),
                Some(models),
            ))
        }
        Some("delete") => {
            let Some(id) = subargs.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                bail!("Usage: /memory mm delete <id>");
            };
            let _delete_resp = api.delete_mental_model(&scope.bank_id, id).await?;
            Ok((
                MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "deleted": id }),
                    format!("Deleted mental model '{id}'."),
                )
                .with_refresh(),
                None,
            ))
        }
        Some("reload") => {
            let models = filter_models_for_scope(api.list_mental_models(&scope.bank_id, "content").await?, scope);
            let msg = format!(
                "Reloaded {} mental model(s) into session prompt snapshot.",
                models.len()
            );
            Ok((
                MemoryCommandReply::ok(json!({ "backend": "hindsight", "reloaded": models.len() }), msg).with_refresh(),
                Some(models),
            ))
        }
        Some(other) => {
            bail!(
                "Unknown `/memory mm` subcommand '{other}'. Expected: list, show <id>, refresh [id], history <id>, seed, delete <id>, reload"
            )
        }
    }
}
