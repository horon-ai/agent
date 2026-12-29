//! What a definition asks for that a subagent will not get.

use super::AgentDefinition;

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
        self.unread_note().into_iter().chain(tools).collect()
    }

    /// The header keys that are not read. A definition written for another agent
    /// may take tools away with one of them, and here it does not.
    pub fn unread_note(&self) -> Option<String> {
        let keys: Vec<&str> = self
            .unread
            .keys()
            .map(String::as_str)
            .filter(|key| !PLAIN_KEYS.contains(key))
            .collect();
        if keys.is_empty() {
            return None;
        }
        let mut note = format!("Not read from the header: {}.", keys.join(", "));
        if keys
            .iter()
            .any(|key| key.to_ascii_lowercase().starts_with("disallowed"))
        {
            note.push_str(" No tool is taken away by it: list the tools it may use under `tools`.");
        }
        Some(note)
    }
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
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(
            said[0].contains("disallowedTools") && said[0].contains("under `tools`"),
            "{said:?}"
        );
        assert!(said[1].contains("Blah") && said[2].contains("whole tools"), "{said:?}");
        // A misspelled `tools` would leave the subagent with every tool.
        assert!(notes("tool: read")[0].contains("header: tool."));
        for definition in bundled::definitions() {
            assert_eq!(definition.notes(), Vec::<String>::new(), "{}", definition.name);
        }
    }

    #[test]
    fn edit_and_rename_keep_unread_header_keys() {
        use super::super::store::{self, Changes, Roots, Scope};

        let dir = tempfile::tempdir().unwrap();
        let roots = Roots {
            project: None,
            home: dir.path().to_path_buf(),
        };
        let agents_dir = dir.path().join("agents");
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
        assert!(
            renamed
                .unread_note()
                .is_some_and(|note| note.contains("disallowedTools") && !note.contains("color"))
        );
    }
}
