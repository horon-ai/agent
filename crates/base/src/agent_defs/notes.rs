//! What a definition asks for that a subagent will not get.

use super::{AgentDefinition, ToolList};
use horon_agent_provider_core::anthropic::claude_short_name;
use std::collections::BTreeSet;

/// The tools a `task` subagent can be given.
pub const CHILD_TOOLS: &[&str] = &[
    "read",
    "ls",
    "agentgrep",
    "ast_grep",
    "lsp",
    "web_search",
    "webfetch",
    "horon",
    "write",
    "edit",
    "replace",
    "apply_patch",
    "ast_edit",
    "bash",
    "debug",
    "browser",
    "undo",
    "redo",
    "context_notes",
    "manage_skill",
    "irc",
];

/// Memory tools a child receives only when its role lists them, and only when
/// the parent's registry offers them (the active memory backend decides which).
pub const MEMORY_CHILD_TOOLS: &[&str] = &["memory", "recall", "retain", "reflect", "memory_edit", "learn"];

/// Header keys that say nothing about how the subagent runs.
const PLAIN_KEYS: &[&str] = &["color", "version", "license", "author", "metadata"];

impl AgentDefinition {
    /// One line for each header key that is not read and each tool that gives
    /// the subagent nothing.
    pub fn notes(&self) -> Vec<String> {
        let taken = self
            .disallowed()
            .into_iter()
            .filter(|tool| taken_by(tool).is_empty())
            .map(|tool| format!("{tool:?} takes nothing away: name a whole tool"));
        let tools = self.tools.iter().flatten().filter_map(|tool| {
            let name = tool.trim();
            let known = horon_agent_tool_types::resolve_tool_name(name);
            if name.contains('(') {
                Some(format!("{name:?} grants nothing: a role names whole tools"))
            } else if CHILD_TOOLS.contains(&known) || MEMORY_CHILD_TOOLS.contains(&known) {
                None
            } else {
                Some(format!("{name:?} gives a `task` subagent nothing: it has no such tool"))
            }
        });
        let model = self.model.as_deref().filter(|model| claude_short_name(model).is_some());
        let model = model.map(|model| {
            format!(
                "{model:?} is the newest such model that the provider lists, or falls through to the next layer (in the end, the parent's model) without one"
            )
        });
        self.unread_note()
            .into_iter()
            .chain(model)
            .chain(taken)
            .chain(tools)
            .collect()
    }

    /// What the definition lists under `disallowedTools`, as it is written there.
    fn disallowed(&self) -> Vec<String> {
        self.unread
            .iter()
            .filter(|(key, _)| is_disallowed(key))
            .flat_map(|(_, value)| serde_yaml::from_value::<ToolList>(value.clone()))
            .flat_map(ToolList::into_tools)
            .collect()
    }

    /// The tools `disallowedTools` takes away from the subagent.
    pub fn without(&self) -> BTreeSet<String> {
        self.disallowed().iter().flat_map(|tool| taken_by(tool)).collect()
    }

    /// The header keys that are not read.
    pub fn unread_note(&self) -> Option<String> {
        let keys: Vec<&str> = self
            .unread
            .keys()
            .map(String::as_str)
            .filter(|key| !PLAIN_KEYS.contains(key) && !(is_disallowed(key) && !self.disallowed().is_empty()))
            .collect();
        (!keys.is_empty()).then(|| format!("Not read from the header: {}.", keys.join(", ")))
    }
}

fn is_disallowed(key: &str) -> bool {
    key.replace(['-', '_'], "").eq_ignore_ascii_case("disallowedTools")
}

/// The tools one entry of `disallowedTools` takes away. Running a command and
/// changing a file are one tool elsewhere and several here, so `Bash`, `Edit`
/// and `Write` take each of them.
fn taken_by(entry: &str) -> Vec<String> {
    let name = entry.strip_suffix("__*").unwrap_or(entry);
    if name.contains(['(', '*']) {
        return Vec::new();
    }
    let tools: &[&str] = match horon_agent_tool_types::resolve_tool_name(name) {
        "bash" => &["bash", "monitor", "eval", "debug"],
        "edit" => &["edit", "replace", "apply_patch", "ast_edit"],
        "write" => &["write", "apply_patch"],
        other => &[other],
    };
    tools.iter().map(|tool| (*tool).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::super::{AgentDefinition, AgentDefinitionSource, bundled, parse_text};

    fn notes(header: &str) -> Vec<String> {
        let (frontmatter, body) = parse_text(&format!("---\nname: a\n{header}\n---\nDo it.")).unwrap();
        AgentDefinition::from_parts(
            "a".into(),
            frontmatter,
            body,
            AgentDefinitionSource::User,
            "a.md".into(),
        )
        .notes()
    }

    #[test]
    fn a_definition_says_what_it_does_not_give() {
        assert_eq!(notes("tools: Read, Grep, recall\ncolor: blue"), Vec::<String>::new());
        let said = notes("tools: [Read, Blah, Bash(git log)]\ndisallowedTools: Write");
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].contains("Blah") && said[1].contains("whole tools"), "{said:?}");
        let said = notes("disallowedTools: [Bash(git push:*), Bash]\npermissionMode: plan");
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(
            said[0].contains("header: permissionMode.") && said[1].contains("Bash(git push:*)"),
            "{said:?}"
        );
        // Each of these changes files.
        let (frontmatter, body) = parse_text("---\nname: a\ndisallowedTools: Edit, mcp__db__*\n---\nDo it.").unwrap();
        let source = AgentDefinitionSource::User;
        let definition = AgentDefinition::from_parts("a".into(), frontmatter, body, source, "a.md".into());
        let without = Vec::from_iter(definition.without());
        assert_eq!(without, ["apply_patch", "ast_edit", "edit", "mcp__db", "replace"]);
        assert_eq!(definition.notes(), Vec::<String>::new());
        assert!(notes("model: Sonnet")[0].contains("newest"));
        assert_eq!(notes("model: gpt-5"), Vec::<String>::new());
        // A misspelled `tools` would leave the subagent with every tool.
        assert!(notes("tool: read")[0].contains("header: tool."));
        for definition in bundled::definitions() {
            assert_eq!(definition.notes(), Vec::<String>::new(), "{}", definition.name);
        }
    }

    #[test]
    fn edit_and_rename_keep_unread_header_keys() {
        use super::super::store::{self, Changes, Roots, Scope};

        // A rename also reads and writes the settings of the current home.
        crate::memory::memory_test_support::TempHome::with(|home| {
            let roots = Roots {
                project: None,
                home: home.path().to_path_buf(),
            };
            let agents_dir = home.path().join("agents");
            std::fs::create_dir_all(&agents_dir).unwrap();
            std::fs::write(
                agents_dir.join("review.md"),
                "---\nname: review\ndescription: Checks code\ntools: [read]\ndisallowedTools: Write\ncolor: blue\n---\nCheck it.\n",
            )
            .unwrap();

            store::edit(
                &roots,
                "review",
                Scope::User,
                Changes {
                    description: Some("Checks code closely".into()),
                    ..Changes::default()
                },
            )
            .unwrap();
            let edited = roots.discover().into_iter().find(|d| d.name == "review").unwrap();
            assert_eq!(edited.description.as_deref(), Some("Checks code closely"));
            assert!(edited.unread.contains_key("disallowedTools"));
            assert!(edited.unread.contains_key("color"));

            store::rename(&roots, "review", "audit").unwrap();
            let renamed = roots.discover().into_iter().find(|d| d.name == "audit").unwrap();
            assert!(renamed.unread.contains_key("disallowedTools"));
            assert!(renamed.unread.contains_key("color"));
            assert!(renamed.without().contains("write"));
        });
    }
}
