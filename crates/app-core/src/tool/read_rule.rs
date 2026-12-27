//! `rule://` reads: a native markdown rule's instructions.
//!
//! `rule://<name>` returns the frontmatter-stripped body of the active rule
//! named `<name>` for this session's workspace and role (`main` or `sub`), and
//! marks `rule://<name>` as already read in the session so a later file touch
//! matching the rule's globs does not attach a duplicate `<project-rule>`.

use super::super::{ReadInput, page_text};
use crate::tool::read_selector::{Selector, split_uri_and_selector};
use crate::tool::{ToolContext, ToolOutput};
use anyhow::{Result, anyhow};

pub(super) const SCHEME: &str = "rule://";

pub(super) fn read_rule_url(params: &ReadInput, ctx: &ToolContext) -> Result<ToolOutput> {
    let (uri, selector) = split_uri_and_selector(&params.file_path)?;
    // Like `skill://`, a rule is read to be followed rather than edited: whole
    // and without line numbers unless an explicit selector or range was passed.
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
        .and_then(|_| uri.get(SCHEME.len()..))
        .ok_or_else(|| anyhow!("not a rule:// reference: {uri}"))?
        .trim();
    if reference.is_empty() {
        return Err(anyhow!("rule:// needs a rule name, as in rule://<name>"));
    }
    if reference.contains('/') || reference.contains('\\') || reference.contains("..") {
        return Err(anyhow!(
            "rule:// does not accept subpaths: {reference}; use rule://<name>"
        ));
    }

    let registry = horon_agent_base::rules::RuleRegistry::load_for_session(ctx.working_dir.as_deref(), &ctx.session_id);
    let rule = registry
        .get(reference)
        .ok_or_else(|| unknown_rule(&registry, reference))?;

    crate::tool::path_policy::enforce_resolved_read("read", &rule.path, ctx)?;
    let body = rule.body()?;
    let page = page_text(params, &selector, &body)?;
    crate::tool::nested_agents::mark_rule_injected(&ctx.session_id, &format!("rule://{}", rule.name));
    let output = format!("## Rule: {}\nSource: {}\n\n{page}", rule.name, rule.path.display());
    Ok(ToolOutput::new(output).with_title(params.file_path.clone()))
}

fn unknown_rule(registry: &horon_agent_base::rules::RuleRegistry, reference: &str) -> anyhow::Error {
    const LISTED: usize = 40;
    let mut names: Vec<&str> = registry.rules().iter().map(|rule| rule.name.as_str()).collect();
    names.sort_unstable();
    if names.is_empty() {
        return anyhow!("rule:// names no active rule: {reference}. No rules are active.");
    }
    let more = names.len().saturating_sub(LISTED);
    names.truncate(LISTED);
    let mut message = format!(
        "rule:// names no active rule: {reference}. Available: {}",
        names.join(", ")
    );
    if more > 0 {
        message.push_str(&format!(" (and {more} more)"));
    }
    anyhow!(message)
}

#[cfg(test)]
#[path = "read_rule_tests.rs"]
mod tests;
