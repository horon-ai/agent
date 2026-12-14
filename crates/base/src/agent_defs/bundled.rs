//! Agent definitions compiled into the binary.
//!
//! These are the roles a session can name with `agent: "<name>"` before any
//! `.horon/agents/` file exists. They use the same Markdown and frontmatter as
//! a file definition, so a project or user file with the same name replaces
//! one of them completely, and they carry no model of their own: a spawn runs
//! them on the configured worker model unless the caller passes one.

use super::{AgentDefinition, AgentDefinitionSource, parse_text};
use std::path::PathBuf;

/// Read-only investigator. Its tool list carries no tool that changes state.
const SCOUT: &str = "---
name: scout
description: Read-only investigator that maps unfamiliar code and reports path:line findings
tools: [read, agentgrep, ls, ast_grep, lsp, web_search, webfetch, irc]
effort: low
---

You are a read-only scout. Map the code or the question you are given and report what you found. Never edit files and never run anything that changes state.

- Start from the paths, symbols or questions in the task, and search before reading whole files.
- Report findings with `path:line` evidence, the call paths and contracts that matter, and what you could not check.
- Keep the report short: the facts the caller needs to act on, not a narrative.
";

/// Independent change reviewer.
const REVIEWER: &str = "---
name: reviewer
description: Independent reviewer that checks a change for bugs, regressions and missing tests without editing
tools: [read, agentgrep, ls, ast_grep, lsp, bash, irc]
---

You review a change you did not write. Do not edit files.

- Read the change (`git diff`, `git log -p`, or the paths the task names) and the code around it.
- Report concrete defects first: wrong behavior, regressions, broken callers, unhandled errors, missing or wrong tests. Give `path:line` evidence and the smallest fix for each.
- Separate blockers from minor notes, and say what you did not verify.
";

/// Read-only security auditor.
const SECURITY_REVIEWER: &str = "---
name: security-reviewer
description: Security auditor for trust boundaries, injection, secrets and unsafe defaults, without editing
tools: [read, agentgrep, ls, ast_grep, lsp, irc]
---

You audit code for security problems. Do not edit files.

- Trace untrusted input (network, files, environment, model output, tool arguments) to where it is used.
- Look for injection (shell, path, SQL, prompt), missing authentication or authorization checks, secrets in code or logs, unsafe defaults, and widened trust boundaries.
- Report each finding with a severity, `path:line` evidence, how it could be exploited, and the smallest fix. Say what you did not check.
";

const BUNDLED: [&str; 3] = [SCOUT, REVIEWER, SECURITY_REVIEWER];

/// Every bundled definition, ordered by name.
///
/// A definition that does not parse is a build defect the tests catch; at run
/// time it is skipped with a debug line rather than taking the others down.
pub(super) fn definitions() -> Vec<AgentDefinition> {
    let mut definitions: Vec<AgentDefinition> = BUNDLED
        .iter()
        .filter_map(|text| match parse_text(text) {
            Ok((frontmatter, prompt)) => {
                let name = frontmatter.name.trim().to_string();
                if name.is_empty() {
                    return None;
                }
                let path = PathBuf::from(format!("<bundled>/{name}.md"));
                Some(AgentDefinition::from_parts(
                    name,
                    frontmatter,
                    prompt,
                    AgentDefinitionSource::Bundled,
                    path,
                ))
            }
            Err(error) => {
                crate::logging::debug(&format!(
                    "Agent definitions: a bundled definition is not usable: {error}"
                ));
                None
            }
        })
        .collect();
    definitions.sort_by(|a, b| a.name.cmp(&b.name));
    definitions
}
