//! Static system-prompt rendering for native markdown rules.
//!
//! Always-apply rules (`alwaysApply: true` and sticky `RULES.md` files) render
//! inline under `# Rules` in discovery precedence order (`Project > User`,
//! `horon-agent > agents > omp`), bounded by [`ALWAYS_RULES_BUDGET_BYTES`].
//! Conditional rules carrying a `description` or `globs` render as a sorted
//! summary index under `# Available Rules`, bounded by
//! [`AVAILABLE_RULES_BUDGET_BYTES`], so the model can load matching rules on
//! demand with `read rule://<name>`.

use std::path::Path;

use crate::rules::Rule;

/// Maximum UTF-8 byte length of the rendered `# Rules` block, including any
/// truncation notice.
pub const ALWAYS_RULES_BUDGET_BYTES: usize = 64 * 1024;

/// Maximum UTF-8 byte length of the rendered `# Available Rules` index block,
/// including any omission notice.
pub const AVAILABLE_RULES_BUDGET_BYTES: usize = 32 * 1024;

const RULE_DESC_MAX_CHARS: usize = 240;

const ALWAYS_RULES_HEADER: &str = "# Rules";
const ALWAYS_RULES_TRUNCATION_NOTICE: &str = "\n\n[Note: remaining always-apply rules omitted to stay within the 64 KiB rules budget; use read rule://<name> to inspect individual rules]";

const AVAILABLE_RULES_HEADER: &str = "# Available Rules\n\n\
    Read a matching rule with the `read` tool at `rule://<name>` when its description or file globs fit the task:\n";

/// Render the combined native rules prompt section and its byte count for
/// `(working_dir, is_subagent)`.
///
/// Returns `(None, 0)` when `HORON_AGENT_NO_RULES=1` is set or no discovered
/// rule contributes to either `# Rules` or `# Available Rules`, adding zero
/// bytes to the static system prompt.
pub(crate) fn load_rules_section(working_dir: Option<&Path>, is_subagent: bool) -> (Option<String>, usize) {
    if super::discovery::rules_disabled() {
        return (None, 0);
    }
    let rules = crate::rules::effective_for_session(working_dir, is_subagent);
    if rules.is_empty() {
        return (None, 0);
    }

    let always = render_always_rules(&rules);
    let available = render_available_rules(&rules);

    let section = match (always, available) {
        (None, None) => return (None, 0),
        (Some(always), None) => always,
        (None, Some(available)) => available,
        (Some(always), Some(available)) => format!("{always}\n\n{available}"),
    };
    let len = section.len();
    (Some(section), len)
}

fn render_always_rules(rules: &[Rule]) -> Option<String> {
    let mut loaded = Vec::new();
    let mut full_len = ALWAYS_RULES_HEADER.len();

    for rule in rules.iter().filter(|rule| rule.always_apply) {
        let raw_body = match rule.body() {
            Ok(body) => body,
            Err(error) => {
                crate::logging::debug(&format!(
                    "Rules: skipping unreadable always-apply rule {} ({}): {error}",
                    rule.name,
                    rule.path.display()
                ));
                continue;
            }
        };
        let trimmed = raw_body.trim();
        if trimmed.is_empty() {
            crate::logging::debug(&format!(
                "Rules: skipping empty always-apply rule {} ({})",
                rule.name,
                rule.path.display()
            ));
            continue;
        }
        full_len += "\n\n### ".len() + rule.name.len() + "\n\n".len() + trimmed.len();
        loaded.push((rule.name.as_str(), raw_body));
    }

    if loaded.is_empty() {
        return None;
    }

    if full_len <= ALWAYS_RULES_BUDGET_BYTES {
        let mut block = String::with_capacity(full_len);
        block.push_str(ALWAYS_RULES_HEADER);
        for (name, raw_body) in &loaded {
            block.push_str("\n\n### ");
            block.push_str(name);
            block.push_str("\n\n");
            block.push_str(raw_body.trim());
        }
        return Some(block);
    }

    let content_limit = ALWAYS_RULES_BUDGET_BYTES.saturating_sub(ALWAYS_RULES_TRUNCATION_NOTICE.len());
    let mut block = String::with_capacity(ALWAYS_RULES_BUDGET_BYTES);
    block.push_str(ALWAYS_RULES_HEADER);

    for (name, raw_body) in &loaded {
        let body = raw_body.trim();
        let header_len = "\n\n### ".len() + name.len() + "\n\n".len();
        if block.len() + header_len >= content_limit {
            break;
        }
        let remaining = content_limit - (block.len() + header_len);
        if body.len() <= remaining {
            block.push_str("\n\n### ");
            block.push_str(name);
            block.push_str("\n\n");
            block.push_str(body);
        } else {
            let cut = floor_char_boundary(body, remaining);
            if cut > 0 {
                block.push_str("\n\n### ");
                block.push_str(name);
                block.push_str("\n\n");
                block.push_str(&body[..cut]);
            }
            break;
        }
    }

    block.push_str(ALWAYS_RULES_TRUNCATION_NOTICE);
    debug_assert!(block.len() <= ALWAYS_RULES_BUDGET_BYTES);
    Some(block)
}

fn render_available_rules(rules: &[Rule]) -> Option<String> {
    let mut conditional: Vec<&Rule> = rules
        .iter()
        .filter(|rule| !rule.always_apply && (rule.description.is_some() || !rule.globs.is_empty()))
        .collect();
    if conditional.is_empty() {
        return None;
    }

    conditional.sort_by(|a, b| a.name.cmp(&b.name));

    let lines: Vec<String> = conditional
        .into_iter()
        .filter_map(|rule| {
            let desc = rule
                .description
                .as_deref()
                .map(clip_rule_description)
                .filter(|text| !text.is_empty());
            if desc.is_none() && rule.globs.is_empty() {
                return None;
            }
            let mut line = format!("- `rule://{}`", rule.name);
            if !rule.globs.is_empty() {
                line.push_str(" (applies to: `");
                line.push_str(&rule.globs.join(", "));
                line.push_str("`)");
            }
            if let Some(desc) = desc {
                line.push_str(" - ");
                line.push_str(&desc);
            }
            Some(line)
        })
        .collect();

    if lines.is_empty() {
        return None;
    }

    let full = format_available_block(&lines, 0);
    if full.len() <= AVAILABLE_RULES_BUDGET_BYTES {
        return Some(full);
    }

    let total = lines.len();
    let mut fits = 0usize;
    let mut over = total;
    while over - fits > 1 {
        let middle = fits + (over - fits) / 2;
        if format_available_block(&lines[..middle], total - middle).len() <= AVAILABLE_RULES_BUDGET_BYTES {
            fits = middle;
        } else {
            over = middle;
        }
    }

    let mut bounded = format_available_block(&lines[..fits], total - fits);
    if bounded.len() > AVAILABLE_RULES_BUDGET_BYTES {
        let cut = floor_char_boundary(&bounded, AVAILABLE_RULES_BUDGET_BYTES);
        bounded.truncate(cut);
    }
    Some(bounded)
}

fn format_available_block(kept: &[String], omitted: usize) -> String {
    let mut section = String::from(AVAILABLE_RULES_HEADER);
    for line in kept {
        section.push('\n');
        section.push_str(line);
    }
    if omitted > 0 {
        section.push_str(&format!(
            "\n\n({omitted} more rules omitted to stay within the 32 KiB index budget)"
        ));
    }
    section
}

fn clip_rule_description(description: &str) -> String {
    let one_line = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= RULE_DESC_MAX_CHARS {
        return one_line;
    }
    let mut clipped: String = one_line.chars().take(RULE_DESC_MAX_CHARS.saturating_sub(1)).collect();
    clipped.push('…');
    clipped
}

fn floor_char_boundary(text: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}
