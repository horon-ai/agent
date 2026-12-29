//! `skill://` reads: a skill's instructions, or a file inside its directory.
//!
//! `skill://<name>` returns the body of the skill's SKILL.md under a short
//! header naming its directory, and `skill://<name>/<path>` returns a file
//! relative to that directory. Names may carry a namespace (`claude/review`),
//! so the longest registered name that prefixes the reference wins and the
//! remainder is the path.
//!
//! The registry is the session's effective one: global skills plus the
//! workspace overlay of `ctx.working_dir`, so a project skill is readable only
//! from its own workspace. A file is resolved to its real location, which must
//! stay inside the skill's real directory; the deny policy then judges that
//! real path, so a skill cannot be used to read a file the policy refuses.

use super::{ReadInput, page_text};
use crate::skill::{Skill, SkillRegistry};
use crate::tool::read_selector::Selector;
use crate::tool::{ToolContext, ToolOutput};
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};

pub(super) const SCHEME: &str = "skill://";

pub(super) async fn read_skill_url(params: &ReadInput, ctx: &ToolContext) -> Result<ToolOutput> {
    let (uri, selector) = crate::tool::read_selector::split_uri_and_selector(&params.file_path)?;
    // A skill is read to be followed, not edited: whole and without line
    // numbers, so a long skill costs one call and no number column. An
    // explicit selector or range still pages with numbers.
    let explicit_range =
        params.start_line.is_some() || params.end_line.is_some() || params.offset.is_some() || params.limit.is_some();
    let selector = if matches!(selector, Selector::None) && !explicit_range {
        Selector::Raw
    } else {
        selector
    };
    let reference = uri
        .get(..SCHEME.len())
        .filter(|scheme| scheme.eq_ignore_ascii_case(SCHEME))
        .map(|_| &uri[SCHEME.len()..])
        .ok_or_else(|| anyhow!("not a skill:// reference: {uri}"))?
        .trim()
        .trim_end_matches('/');
    if reference.is_empty() {
        return Err(anyhow!("skill:// needs a skill name, as in skill://<name>"));
    }

    let registry = effective_registry(ctx).await;
    let (skill, relative) = split_reference(&registry, reference).ok_or_else(|| unknown_skill(&registry, reference))?;

    let output = match relative {
        None => {
            crate::tool::path_policy::enforce_resolved_read("read", &skill.path, ctx)?;
            let body = skill.body()?;
            let page = page_text(params, &selector, &body)?;
            format!(
                "## Skill: {}\nBase directory: {}\n\n{page}",
                skill.name,
                skill_dir(skill).display()
            )
        }
        Some(relative) => {
            let target = resolve_inside(skill, relative)?;
            crate::tool::path_policy::enforce_resolved_read("read", &target, ctx)?;
            let content = crate::tool::file_write::read_regular_text(&target)
                .await
                .map_err(|error| anyhow!("skill://{}/{relative}: {error}", skill.name))?;
            page_text(params, &selector, &content)?
        }
    };
    Ok(ToolOutput::new(output).with_title(params.file_path.clone()))
}

/// The session's skills: the shared global registry with this workspace's
/// overlay on top.
async fn effective_registry(ctx: &ToolContext) -> SkillRegistry {
    let global = SkillRegistry::shared_registry();
    let base = global.read().await;
    SkillRegistry::effective_for_working_dir(&base, ctx.working_dir.as_deref())
}

/// The refusal for a name no skill has, listing the names that exist so the
/// next call can use one instead of asking for the list first.
fn unknown_skill(registry: &SkillRegistry, reference: &str) -> anyhow::Error {
    const LISTED: usize = 40;
    let mut names: Vec<&str> = registry
        .offered()
        .into_iter()
        .map(|skill| skill.name.as_str())
        .collect();
    names.sort_unstable();
    if names.is_empty() {
        return anyhow!("skill:// names no installed skill: {reference}. No skills are available.");
    }
    let more = names.len().saturating_sub(LISTED);
    names.truncate(LISTED);
    let mut message = format!(
        "skill:// names no installed skill: {reference}. Available: {}",
        names.join(", ")
    );
    if more > 0 {
        message.push_str(&format!(" (and {more} more)"));
    }
    anyhow!(message)
}

/// Split `reference` into the longest registered skill name it starts with and
/// the path after it. `None` when no registered name prefixes it.
fn split_reference<'r, 'a>(registry: &'r SkillRegistry, reference: &'a str) -> Option<(&'r Skill, Option<&'a str>)> {
    if let Some(skill) = registry.get(reference) {
        return Some((skill, None));
    }
    reference
        .char_indices()
        .rev()
        .filter(|(_, ch)| *ch == '/')
        .find_map(|(index, _)| {
            let relative = &reference[index + 1..];
            registry
                .get(&reference[..index])
                .filter(|_| !relative.is_empty())
                .map(|skill| (skill, Some(relative)))
        })
}

fn skill_dir(skill: &Skill) -> &Path {
    skill.path.parent().unwrap_or(Path::new("."))
}

/// The real path of `relative` inside the skill directory, refused when it
/// leaves that directory through `..`, an absolute path, or a symlink.
fn resolve_inside(skill: &Skill, relative: &str) -> Result<PathBuf> {
    let dir = skill_dir(skill);
    let root = dir
        .canonicalize()
        .map_err(|error| anyhow!("skill://{}: cannot open the skill directory: {error}", skill.name))?;
    let target = dir
        .join(relative)
        .canonicalize()
        .map_err(|error| anyhow!("skill://{}/{relative}: {error}", skill.name))?;
    if !target.starts_with(&root) {
        return Err(anyhow!("skill:// path resolves outside the skill directory"));
    }
    Ok(target)
}

#[cfg(test)]
#[path = "read_skill_tests.rs"]
mod tests;
