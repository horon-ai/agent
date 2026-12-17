use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::agent_defs::AgentDefinition;
use crate::agent_defs::selection::{Layers, Origin, Selection, select};
use crate::agent_defs::store::{self, Changes, Draft, Roots, Scope, Setting};
use crate::cli::args::{AgentsArgs, AgentsCommand};
use crate::config::Config;

const TRUST_HINT: &str = "(pass --trust-workspace to trust this workspace)";

pub(super) fn run(args: &AgentsArgs, cwd: Option<&Path>) -> Result<()> {
    let project = match cwd {
        Some(cwd) => cwd.canonicalize()?,
        None => std::env::current_dir()?.canonicalize()?,
    };
    let home = crate::storage::horon_agent_dir()?;
    let allow_project = crate::workspace_trust::allows_shell_hooks(&project);
    let roots = Roots {
        project: allow_project.then_some(project),
        home,
    };
    execute(args, &roots, io::stdout().lock())
}

fn execute(args: &AgentsArgs, roots: &Roots, mut out: impl Write) -> Result<()> {
    let Some(action) = &args.action else {
        return list(roots, args.json, &mut out);
    };
    match action {
        AgentsCommand::List { json } => list(roots, *json, &mut out),
        AgentsCommand::Show { name, json } => show(roots, name, *json, &mut out),
        AgentsCommand::Create {
            name,
            description,
            prompt,
            prompt_file,
            tools,
            model,
            effort,
            project,
        } => {
            let prompt = prompt_text(prompt.as_deref(), prompt_file.as_deref())?
                .context("A subagent needs --prompt or --prompt-file")?;
            let draft = Draft {
                name: name.trim().to_string(),
                description: description.clone(),
                prompt,
                tools: tools.as_deref().and_then(parse_tools),
                model: model.clone(),
                effort: effort.clone(),
            };
            let path =
                store::create(roots, scope(*project), draft).map_err(|err| project_hint(err, roots, *project))?;
            writeln!(out, "Created {:?}: {}", name.trim(), path.display())?;
            Ok(())
        }
        AgentsCommand::Edit {
            name,
            description,
            prompt,
            prompt_file,
            tools,
            model,
            effort,
            project,
        } => {
            let changes = Changes {
                description: description.clone(),
                prompt: prompt_text(prompt.as_deref(), prompt_file.as_deref())?,
                tools: tools.as_deref().map(parse_tools),
                model: model.as_deref().map(clearable),
                effort: effort.as_deref().map(clearable),
            };
            if changes.description.is_none()
                && changes.prompt.is_none()
                && changes.tools.is_none()
                && changes.model.is_none()
                && changes.effort.is_none()
            {
                bail!("Nothing to change: pass --description, --prompt, --prompt-file, --tools, --model or --effort");
            }
            let path =
                store::edit(roots, name, scope(*project), changes).map_err(|err| project_hint(err, roots, *project))?;
            writeln!(out, "Updated {:?}: {}", name.trim(), path.display())?;
            Ok(())
        }
        AgentsCommand::Rename { old, new } => {
            let path = store::rename(roots, old, new)?;
            writeln!(out, "Renamed {:?} to {:?}: {}", old.trim(), new.trim(), path.display())?;
            Ok(())
        }
        AgentsCommand::Delete { name } => {
            let path = store::delete(roots, name)?;
            writeln!(out, "Deleted {:?}: {}", name.trim(), path.display())?;
            Ok(())
        }
        AgentsCommand::Reset { name, project } => {
            let removed = store::reset(roots, name, *project).map_err(|err| project_hint(err, roots, *project))?;
            for path in &removed {
                writeln!(out, "Removed {}", path.display())?;
            }
            if removed.is_empty() {
                writeln!(
                    out,
                    "{:?} is already built-in: no override file found; its [subagents.{}] settings are cleared",
                    name.trim(),
                    name.trim()
                )?;
            }
            Ok(())
        }
        AgentsCommand::Set { target, model, effort } => {
            let model = setting(model.as_deref());
            let effort = setting(effort.as_deref());
            if model == Setting::Keep && effort == Setting::Keep {
                bail!("Nothing to set: pass --model and/or --effort");
            }
            store::set(roots, target, model, effort)?;
            let config = Config::load_strict()?;
            if target.trim() == "all" {
                match defaults_line(&config) {
                    Some(line) => writeln!(out, "{line}")?,
                    None => writeln!(out, "No defaults for every subagent: each keeps its own settings")?,
                }
                return Ok(());
            }
            let definition = find(roots, target)?;
            let selection = selection_for(&definition, &config);
            writeln!(
                out,
                "Set {:?}: model {}, effort {}",
                definition.name,
                describe(selection.model.as_deref(), selection.model_from),
                describe(selection.effort.as_deref(), selection.effort_from),
            )?;
            Ok(())
        }
    }
}

fn list(roots: &Roots, json: bool, out: &mut impl Write) -> Result<()> {
    // Reading never fails on a config.toml that does not parse: it shows what
    // the runtime would use, as the listing did before it showed settings.
    let config = Config::load();
    let definitions = roots.discover();
    if json {
        let entries: Vec<Value> = definitions
            .iter()
            .map(|definition| entry_json(definition, &selection_for(definition, &config), false))
            .collect();
        writeln!(out, "{}", serde_json::to_string_pretty(&entries)?)?;
        return Ok(());
    }
    if roots.project.is_none() {
        writeln!(out, "Project definitions are hidden until the workspace is trusted.")?;
    }
    if definitions.is_empty() {
        writeln!(out, "No agent definitions found.")?;
    }
    if let Some(line) = defaults_line(&config) {
        writeln!(out, "{line}")?;
    }
    for definition in &definitions {
        write_entry(out, definition, &selection_for(definition, &config))?;
    }
    Ok(())
}

fn show(roots: &Roots, name: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let config = Config::load();
    let definition = find(roots, name)?;
    let selection = selection_for(&definition, &config);
    if json {
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&entry_json(&definition, &selection, true))?
        )?;
        return Ok(());
    }
    write_entry(out, &definition, &selection)?;
    writeln!(out, "prompt:\n{}", definition.prompt)?;
    Ok(())
}

fn find(roots: &Roots, name: &str) -> Result<AgentDefinition> {
    let name = name.trim();
    let definitions = roots.discover();
    if let Some(definition) = definitions.iter().find(|definition| definition.name == name) {
        return Ok(definition.clone());
    }
    let known: Vec<_> = definitions.iter().map(|definition| definition.name.as_str()).collect();
    bail!("Unknown subagent '{name}'. Known subagents: {}", known.join(", "))
}

fn selection_for(definition: &AgentDefinition, config: &Config) -> Selection {
    select(&Layers {
        setting: config.subagents.get(&definition.name),
        definition_model: definition.model.as_deref(),
        definition_effort: definition.effort.as_deref(),
        session_model: None,
        task_model: config.agents.task_model.as_deref(),
        task_effort: config.agents.task_effort.as_deref(),
    })
}

fn defaults_line(config: &Config) -> Option<String> {
    let part = |label: &str, value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| format!("{label} {value}"))
    };
    let parts: Vec<String> = [
        part("model", &config.agents.task_model),
        part("effort", &config.agents.task_effort),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| format!("Defaults for every subagent: {}", parts.join(", ")))
}

fn write_entry(out: &mut impl Write, definition: &AgentDefinition, selection: &Selection) -> Result<()> {
    writeln!(
        out,
        "{:?} ({}): {:?}",
        definition.name,
        definition.source.as_str(),
        definition.path
    )?;
    if let Some(description) = &definition.description {
        writeln!(out, "  description: {description}")?;
    }
    write_choice(out, "model", selection.model.as_deref(), selection.model_from)?;
    write_choice(out, "effort", selection.effort.as_deref(), selection.effort_from)?;
    if let Some(tools) = &definition.tools {
        writeln!(out, "  configured tools: {tools:?}")?;
    }
    Ok(())
}

/// Nothing is printed when no layer chose a value, so the parent's applies.
fn write_choice(out: &mut impl Write, label: &str, value: Option<&str>, origin: Origin) -> Result<()> {
    match (value, origin) {
        (None, Origin::Parent) => {}
        (value, origin) => writeln!(out, "  {label}: {}", describe(value, origin))?,
    }
    Ok(())
}

fn describe(value: Option<&str>, origin: Origin) -> String {
    match value {
        Some(value) => format!("{value:?} ({})", origin.as_str()),
        None => format!("inherit ({})", origin.as_str()),
    }
}

fn entry_json(definition: &AgentDefinition, selection: &Selection, with_prompt: bool) -> Value {
    let mut entry = json!({
        "name": definition.name,
        "source": definition.source.as_str(),
        "path": definition.path.display().to_string(),
        "builtin": store::is_builtin(&definition.name),
        "description": definition.description,
        "tools": definition.tools,
        "model": selection.model,
        "model_from": selection.model_from.as_str(),
        "effort": selection.effort,
        "effort_from": selection.effort_from.as_str(),
    });
    if with_prompt {
        entry["prompt"] = Value::String(definition.prompt.clone());
    }
    entry
}

fn scope(project: bool) -> Scope {
    if project { Scope::Project } else { Scope::User }
}

/// Add the trust hint to the store's error when `--project` had no workspace to write to.
fn project_hint(err: anyhow::Error, roots: &Roots, project: bool) -> anyhow::Error {
    if project && roots.project.is_none() {
        anyhow::anyhow!("{err:#} {TRUST_HINT}")
    } else {
        err
    }
}

fn prompt_text(prompt: Option<&str>, file: Option<&Path>) -> Result<Option<String>> {
    match (prompt, file) {
        (Some(prompt), _) => Ok(Some(prompt.to_string())),
        (None, Some(file)) => std::fs::read_to_string(file)
            .map(Some)
            .with_context(|| format!("Could not read the prompt file {}", file.display())),
        (None, None) => Ok(None),
    }
}

/// `all` lifts the tool restriction; otherwise a comma-separated allow list.
fn parse_tools(raw: &str) -> Option<Vec<String>> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("all") {
        return None;
    }
    Some(
        raw.split(',')
            .map(str::trim)
            .filter(|tool| !tool.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// `default` removes a stored value; anything else is stored as given.
fn clearable(value: &str) -> Option<String> {
    (!value.trim().eq_ignore_ascii_case("default")).then(|| value.to_string())
}

fn setting(value: Option<&str>) -> Setting {
    match value {
        None => Setting::Keep,
        Some(value) => match clearable(value) {
            None => Setting::Clear,
            Some(value) => Setting::Set(value),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::{Args, Command};
    use clap::Parser;

    /// A sandboxed `HORON_HOME` and project root, restored on drop.
    struct Sandbox {
        home: tempfile::TempDir,
        project: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Sandbox {
        fn new() -> Self {
            let guard = crate::storage::lock_test_env();
            let home = tempfile::tempdir().expect("home");
            let project = tempfile::tempdir().expect("project");
            let previous = std::env::var_os("HORON_HOME");
            crate::env::set_var("HORON_HOME", home.path());
            Config::invalidate_cache();
            Self {
                home,
                project,
                previous,
                _guard: guard,
            }
        }

        fn roots(&self, trusted: bool) -> Roots {
            Roots {
                project: trusted.then(|| self.project.path().to_path_buf()),
                home: self.home.path().to_path_buf(),
            }
        }

        fn agents(&self, argv: &[&str]) -> Result<String> {
            self.agents_in(&self.roots(true), argv)
        }

        /// Parse `horon-agent agents <argv>` and run it against `roots`.
        fn agents_in(&self, roots: &Roots, argv: &[&str]) -> Result<String> {
            let mut full = vec!["horon-agent", "agents"];
            full.extend_from_slice(argv);
            let Some(Command::Agents(args)) = Args::try_parse_from(full)?.command else {
                bail!("not an agents command");
            };
            let mut out = Vec::new();
            execute(&args, roots, &mut out)?;
            Ok(String::from_utf8(out)?)
        }

        fn config_text(&self) -> String {
            std::fs::read_to_string(self.home.path().join("config.toml")).unwrap_or_default()
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(previous) => crate::env::set_var("HORON_HOME", previous),
                None => crate::env::remove_var("HORON_HOME"),
            }
            Config::invalidate_cache();
        }
    }

    #[test]
    fn project_definition_wins_only_when_project_is_allowed() -> Result<()> {
        let sandbox = Sandbox::new();
        for (dir, model) in [
            (sandbox.project.path().join(".horon/agents"), "project-model"),
            (sandbox.home.path().join("agents"), "user-model"),
        ] {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(
                dir.join("reviewer.md"),
                format!(
                    "---\nname: reviewer\ndescription: Reviews {model}\nmodel: {model}\neffort: high\ntools: [read]\n---\nPRIVATE ROLE PROMPT\n"
                ),
            )?;
        }
        let text = sandbox.agents(&[])?;
        assert!(text.contains("\"reviewer\" (project):") && text.contains("model: \"project-model\" (definition)"));
        assert!(text.contains("effort: \"high\" (definition)"));
        assert!(text.contains("  description: Reviews project-model\n"));
        for bundled in [
            "scout",
            "security-reviewer",
            "default",
            "memory",
            "plan",
            "tiny",
            "worker",
        ] {
            assert!(
                text.contains(&format!("\"{bundled}\" (bundled):")),
                "{bundled} missing: {text}"
            );
        }
        assert!(!text.contains("user-model") && !text.contains("PRIVATE ROLE PROMPT"));
        assert!(!text.contains("You are a read-only scout."));
        assert!(text.contains("configured tools: [\"read\"]"));

        let text = sandbox.agents_in(&sandbox.roots(false), &["list"])?;
        assert!(text.starts_with("Project definitions are hidden until the workspace is trusted."));
        assert!(text.contains("\"reviewer\" (user):") && text.contains("user-model"));
        assert!(text.contains("\"scout\" (bundled):"));
        assert!(!text.contains("project-model"));
        Ok(())
    }

    #[test]
    fn management_commands_round_trip_through_the_files_they_report() -> Result<()> {
        let sandbox = Sandbox::new();
        let created = sandbox.agents(&[
            "create",
            "review-ui",
            "--description",
            "UI review",
            "--prompt",
            "Review UI",
            "--model",
            "m1",
        ])?;
        let file = sandbox.home.path().join("agents/review-ui.md");
        assert_eq!(created, format!("Created \"review-ui\": {}\n", file.display()));
        assert!(file.is_file());

        let shown: Value = serde_json::from_str(&sandbox.agents(&["show", "review-ui", "--json"])?)?;
        assert_eq!(shown["name"], "review-ui");
        assert_eq!(shown["source"], "user");
        assert_eq!(shown["builtin"], false);
        assert_eq!(shown["model"], "m1");
        assert_eq!(shown["model_from"], "definition");
        assert_eq!(shown["prompt"], "Review UI");
        assert!(shown["tools"].is_null());
        let text = sandbox.agents(&["show", "review-ui"])?;
        assert!(
            text.contains("  model: \"m1\" (definition)\nprompt:\nReview UI"),
            "{text}"
        );

        sandbox.agents(&["edit", "review-ui", "--tools", " read, ls ", "--model", "default"])?;
        let shown: Value = serde_json::from_str(&sandbox.agents(&["show", "review-ui", "--json"])?)?;
        assert_eq!(shown["tools"], json!(["read", "ls"]));
        assert!(shown["model"].is_null() && shown["model_from"] == "parent");

        let set = sandbox.agents(&["set", "worker", "--effort", "high"])?;
        assert!(set.contains("effort \"high\" (subagent setting)"), "{set}");
        let list = sandbox.agents(&["list"])?;
        let worker = list.split("\"worker\" (bundled)").nth(1).context("worker listed")?;
        assert!(
            worker
                .lines()
                .any(|line| line == "  effort: \"high\" (subagent setting)"),
            "{list}"
        );

        let all = sandbox.agents(&["set", "all", "--model", "task-model"])?;
        assert_eq!(all, "Defaults for every subagent: model task-model\n");
        assert!(
            sandbox
                .agents(&[])?
                .starts_with("Defaults for every subagent: model task-model\n")
        );
        let shown: Value = serde_json::from_str(&sandbox.agents(&["show", "review-ui", "--json"])?)?;
        assert_eq!(
            (shown["model"].as_str(), shown["model_from"].as_str()),
            (Some("task-model"), Some("task default"))
        );

        sandbox.agents(&["rename", "review-ui", "ui-review"])?;
        assert!(!file.exists() && sandbox.home.path().join("agents/ui-review.md").is_file());

        let reset = sandbox.agents(&["reset", "worker"])?;
        assert!(reset.contains("already built-in"), "{reset}");
        assert!(!sandbox.config_text().contains("[subagents.worker]"));
        assert!(
            sandbox
                .agents(&["show", "ui-review"])?
                .contains("\"ui-review\" (user):")
        );

        let deleted = sandbox.agents(&["delete", "ui-review"])?;
        assert!(deleted.starts_with("Deleted \"ui-review\":"), "{deleted}");
        assert!(!sandbox.home.path().join("agents/ui-review.md").exists());
        Ok(())
    }

    #[test]
    fn editing_and_resetting_a_built_in_writes_and_removes_its_override() -> Result<()> {
        let sandbox = Sandbox::new();
        sandbox.agents(&["edit", "worker", "--prompt", "Work carefully."])?;
        let text = sandbox.agents(&["show", "worker"])?;
        assert!(
            text.contains("\"worker\" (user):") && text.ends_with("prompt:\nWork carefully.\n"),
            "{text}"
        );
        let reset = sandbox.agents(&["reset", "worker"])?;
        assert!(reset.starts_with("Removed ") && reset.contains("worker.md"), "{reset}");
        assert!(sandbox.agents(&["show", "worker"])?.contains("\"worker\" (bundled):"));
        Ok(())
    }

    #[test]
    fn invalid_management_commands_fail_without_touching_files() {
        let sandbox = Sandbox::new();
        let untrusted = sandbox.roots(false);
        let prompt_file = sandbox.project.path().join("missing.txt").display().to_string();
        let cases: [(&[&str], &str); 10] = [
            (&["create", "task", "--description", "x", "--prompt", "y"], "reserved"),
            (
                &["create", "Bad Name", "--description", "x", "--prompt", "y"],
                "Invalid subagent name",
            ),
            (
                &["create", "ok", "--description", "x", "--prompt", "y", "--tools", ","],
                "at least one tool",
            ),
            (
                &[
                    "create",
                    "ok",
                    "--description",
                    "x",
                    "--prompt",
                    "y",
                    "--effort",
                    "loud",
                ],
                "Invalid effort",
            ),
            (
                &["create", "ok", "--description", "x", "--prompt-file", &prompt_file],
                "Could not read the prompt file",
            ),
            (&["edit", "worker"], "Nothing to change"),
            (&["set", "worker"], "Nothing to set"),
            (&["set", "nope", "--model", "m"], "Unknown subagent 'nope'"),
            (&["delete", "worker"], "reset"),
            (&["rename", "worker", "other"], "built-in"),
        ];
        for (argv, expected) in cases {
            let err = sandbox.agents(argv).expect_err(&format!("{argv:?} must fail"));
            assert!(format!("{err:#}").contains(expected), "{argv:?}: {err:#}");
        }
        let err = sandbox
            .agents_in(
                &untrusted,
                &["create", "p", "--description", "x", "--prompt", "y", "--project"],
            )
            .expect_err("project scope needs a trusted workspace");
        assert!(
            format!("{err:#}").ends_with("(pass --trust-workspace to trust this workspace)"),
            "{err:#}"
        );
        assert!(!sandbox.home.path().join("agents").exists());
        assert!(!sandbox.project.path().join(".horon").exists());
        assert!(sandbox.config_text().is_empty());
    }
}
