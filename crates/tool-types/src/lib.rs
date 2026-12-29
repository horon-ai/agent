pub mod a2ui;
pub mod ansi;
pub mod i18n;
pub mod language;
pub mod slash;
mod verdict;

pub use horon_agent_time::{
    LocalTimeResolution, ParseTimezoneError, Timezone, TimezoneSetting, TimezoneSource, active_timezone,
    active_timezone_setting, active_timezone_source, detect_system_timezone, detect_timezone_from_sources,
    register_os_timezone_detector, set_active_timezone_setting,
};
pub use language::{Language, LanguageSetting, ParseLanguageError, detect_language_from_sources};
pub use verdict::{ToolRejected, ToolVerdict};

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub output: String,
    pub title: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub images: Vec<ToolImage>,
    /// What became of the call, when the layer that produced this output knows.
    /// `None` means no layer made a statement: a reader then tells success from
    /// failure the way it did before verdicts existed.
    pub verdict: Option<ToolVerdict>,
}

#[derive(Debug, Clone)]
pub struct ToolImage {
    pub media_type: String,
    pub data: String,
    pub label: Option<String>,
}

impl ToolOutput {
    pub fn new(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            title: None,
            metadata: None,
            images: Vec::new(),
            verdict: None,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn with_metadata(mut self, metadata: serde_json::Value) -> Self {
        self.metadata = Some(metadata);
        self
    }

    pub fn with_verdict(mut self, verdict: ToolVerdict) -> Self {
        self.verdict = Some(verdict);
        self
    }

    pub fn with_image(mut self, media_type: impl Into<String>, data: impl Into<String>) -> Self {
        self.images.push(ToolImage {
            media_type: media_type.into(),
            data: data.into(),
            label: None,
        });
        self
    }

    pub fn with_labeled_image(
        mut self,
        media_type: impl Into<String>,
        data: impl Into<String>,
        label: impl Into<String>,
    ) -> Self {
        self.images.push(ToolImage {
            media_type: media_type.into(),
            data: data.into(),
            label: Some(label.into()),
        });
        self
    }
}

/// One selectable option in a structured question.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AskOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One question the model wants a human to settle.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AskQuestion {
    /// Stable identifier the caller uses to match an answer. Optional; the
    /// tool derives one from the position when it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub options: Vec<AskOption>,
    /// Index into `options` the model recommends. Absent means no preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<usize>,
    /// Whether more than one option may be selected.
    #[serde(default)]
    pub multi: bool,
}

/// A request for one to four questions, each with two to five options.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AskRequest {
    pub questions: Vec<AskQuestion>,
}

/// The choice returned for one question.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AskAnswer {
    pub question_id: String,
    pub question: String,
    pub selected: Vec<String>,
    /// True when the session resolved the question itself instead of a human.
    pub auto_resolved: bool,
}

/// How a session with no interactive surface resolves `ask`.
///
/// The headless daemon has nobody to ask, so it must either pick the model's
/// recommendation and say so, or refuse and let the model proceed without an
/// answer. It never waits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskPolicy {
    /// Answer every question with its recommended option, or the first one.
    #[default]
    Recommended,
    /// Refuse the call with an explanatory tool error.
    Error,
}

impl AskPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recommended => "recommended",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "recommended" => Some(Self::Recommended),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// The resolved answer set the `ask` tool returns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AskResponse {
    pub answers: Vec<AskAnswer>,
    pub policy: AskPolicy,
}

/// Built-in tools renamed to the names other coding agents use, as
/// `(old, new)`. Resumed sessions, configs and SDK tool lists still carry the
/// old names, so every reader maps them through [`renamed_tool_name`].
pub const RENAMED_TOOLS: &[(&str, &str)] = &[
    ("websearch", "web_search"),
    ("skill_manage", "manage_skill"),
    ("bg", "wait"),
];

/// The current name of a renamed built-in, or `None` when `name` is not an
/// old name.
pub fn renamed_tool_name(name: &str) -> Option<&'static str> {
    RENAMED_TOOLS.iter().find(|(old, _)| *old == name).map(|(_, new)| *new)
}

/// `name` without the namespace an API or a model puts in front of it:
/// `functions.bash` (OpenAI), `default_api.bash` or `default_api:bash` (Gemini).
pub fn without_namespace(name: &str) -> &str {
    ["functions.", "default_api.", "default_api:"]
        .iter()
        .find_map(|namespace| name.strip_prefix(namespace))
        .unwrap_or(name)
}

/// Resolve tool name aliases to their canonical internal names.
///
/// Providers can present tools with Claude Code aliases (e.g. `file_grep`,
/// `shell_exec`) or API namespace prefixes (e.g. `functions.bash`). Models can
/// repeat those names in sub-tool calls such as `batch`, while our registry
/// uses canonical internal names (`agentgrep`, `bash`). This mapping ensures
/// all of those forms resolve correctly.
///
/// This lives in `horon-agent-tool-types` (rather than the tool `Registry`) so that
/// low-level crates such as config can normalize tool names without depending
/// on the full tool subsystem.
pub fn resolve_tool_name(name: &str) -> &str {
    // Some function-calling APIs expose a recipient such as `functions.bash`.
    // Models occasionally preserve that transport namespace when constructing
    // a nested tool call, especially inside `batch`.
    let name = without_namespace(name);
    if let Some(current) = renamed_tool_name(name) {
        return current;
    }

    match name {
        "communicate" => "swarm",
        // What GPT models call to run several tools at once.
        "multi_tool_use.parallel" => "batch",
        "subagent" | "task_runner" => "task",
        "shell" | "shell_exec" | "run_shell_command" | "execute_command" | "exec_command" | "run_command"
        | "run_terminal_cmd" | "run_in_terminal" => "bash",
        "list_dir" | "list_directory" | "list_files" | "LS" => "ls",
        "WebFetch" | "web_fetch" => "webfetch",
        "WebSearch" | "websearch" => "web_search",
        "read_file" | "view_file" | "view" => "read",
        "file_read" => "read",
        "write_file" | "create_file" | "write_to_file" => "write",
        "file_write" => "write",
        "edit_file" => "edit",
        "file_edit" => "edit",
        // `multiedit` merged into `edit` (which accepts an `edits` array), and
        // `patch` merged into `apply_patch` (which accepts unified diffs).
        "multiedit" | "MultiEdit" | "multi_edit" => "edit",
        // Hashline editing shipped as its own tool before it became an `edit`
        // mode; `edit` still accepts that call shape.
        "hashline_edit" => "edit",
        "patch" | "Patch" => "apply_patch",
        // The native grep tool was removed in favor of agentgrep, but models
        // still frequently call `grep` (and OAuth's `file_grep`). agentgrep's
        // grep mode accepts `pattern` as an alias for `query`, so these calls
        // work as-is.
        "grep" | "file_grep" | "grep_search" | "search_file_content" => "agentgrep",
        "skill" | "Skill" => "manage_skill",
        "todoread" | "todowrite" | "todo_read" | "todo_write" | "todos" | "TodoRead" | "TodoWrite" => "todo",
        // The goal tool shipped as `initiative`; sessions resumed from that
        // vocabulary still emit the old name.
        "initiative" | "Initiative" => "goal",
        // The bundled documentation tool shipped as `horon_agent_docs`, then
        // briefly as `documentation`; resumed sessions still emit those names.
        "horon_agent_docs" | "documentation" => "horon",
        // The Anthropic OAuth surface advertises PascalCase tool names and
        // reverse-maps them provider-side for top-level calls, but nested
        // `batch` subcall names bypass that mapping and resolve here (issue
        // #486). Keep these in sync with anthropic_map_tool_name_from_oauth.
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" => "edit",
        "Grep" => "agentgrep",
        "Agent" | "Task" => "task",
        "ScheduleWakeup" => "schedule",
        "AskUserQuestion" | "ask_user" => "ask",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_tool_name;

    #[test]
    fn resolve_tool_name_maps_pascalcase_oauth_aliases() {
        // Anthropic OAuth advertises PascalCase names; batch subcalls resolve
        // through here rather than the provider-side reverse map (issue #486).
        assert_eq!(resolve_tool_name("Read"), "read");
        assert_eq!(resolve_tool_name("Bash"), "bash");
        assert_eq!(resolve_tool_name("Write"), "write");
        assert_eq!(resolve_tool_name("Edit"), "edit");
        assert_eq!(resolve_tool_name("multiedit"), "edit");
        assert_eq!(resolve_tool_name("MultiEdit"), "edit");
        assert_eq!(resolve_tool_name("hashline_edit"), "edit");
        assert_eq!(resolve_tool_name("patch"), "apply_patch");
        assert_eq!(resolve_tool_name("Grep"), "agentgrep");
        assert_eq!(resolve_tool_name("Agent"), "task");
        assert_eq!(resolve_tool_name("Task"), "task");
        assert_eq!(resolve_tool_name("ScheduleWakeup"), "schedule");
        assert_eq!(resolve_tool_name("Skill"), "manage_skill");
        assert_eq!(resolve_tool_name("functions.Read"), "read");
        assert_eq!(resolve_tool_name("default_api:read_file"), "read");
        assert_eq!(resolve_tool_name("default_api.ls"), "ls");
        assert_eq!(resolve_tool_name("multi_tool_use.parallel"), "batch");
        assert_eq!(resolve_tool_name("LS"), "ls");
        assert_eq!(resolve_tool_name("WebFetch"), "webfetch");
        assert_eq!(resolve_tool_name("run_terminal_cmd"), "bash");
        assert_eq!(resolve_tool_name("exec_command"), "bash");
        assert_eq!(resolve_tool_name("list_files"), "ls");
        assert_eq!(resolve_tool_name("grep_search"), "agentgrep");
        assert_eq!(resolve_tool_name("AskUserQuestion"), "ask");
    }
}
