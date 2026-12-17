//! The subagent definition store: create, edit, rename, delete, reset and set.

use super::{Changes, Draft, Roots, Scope, Setting, create, delete, edit, rename, reset, set};
use crate::agent_defs::{AgentDefinition, AgentDefinitionError, AgentDefinitionSource, discover_from_roots};
use crate::config::Config;
use std::path::Path;

/// What a fresh lookup (`project > user > bundled`) finds after a store change.
fn resolve_from_roots(
    name: &str,
    project: Option<&Path>,
    home: &Path,
) -> Result<AgentDefinition, AgentDefinitionError> {
    crate::agent_defs::resolve_in(name, crate::agent_defs::root_dirs(project, home))
}

/// A sandboxed `HORON_HOME` (definitions and `config.toml`) and project root.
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

    fn roots(&self) -> Roots {
        Roots {
            project: Some(self.project.path().to_path_buf()),
            home: self.home.path().to_path_buf(),
        }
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

fn draft(name: &str) -> Draft {
    Draft {
        name: name.into(),
        description: "Reviews UI changes".into(),
        prompt: "Review the UI.".into(),
        tools: Some(vec!["read".into(), "ls".into()]),
        model: Some("ui-model".into()),
        effort: Some("medium".into()),
    }
}

#[test]
fn a_custom_subagent_lives_through_create_edit_rename_set_and_delete() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();

    let path = create(&roots, Scope::User, draft("review-ui")).expect("create");
    assert_eq!(path, sandbox.home.path().join("agents/review-ui.md"));
    let created = resolve_from_roots("review-ui", None, sandbox.home.path()).expect("a fresh read finds it");
    assert_eq!(created.description.as_deref(), Some("Reviews UI changes"));
    assert_eq!(created.prompt, "Review the UI.");
    assert_eq!(created.model.as_deref(), Some("ui-model"));
    assert_eq!(created.effort.as_deref(), Some("medium"));
    assert_eq!(created.tools, Some(vec!["read".to_string(), "ls".to_string()]));

    edit(
        &roots,
        "review-ui",
        Scope::User,
        Changes {
            prompt: Some("Review the UI and its tests.".into()),
            tools: Some(None),
            effort: Some(None),
            ..Changes::default()
        },
    )
    .expect("edit");
    let edited = resolve_from_roots("review-ui", None, sandbox.home.path()).unwrap();
    assert_eq!(edited.prompt, "Review the UI and its tests.");
    assert_eq!(edited.tools, None);
    assert_eq!(edited.effort, None);
    assert_eq!(edited.model.as_deref(), Some("ui-model"));

    set(
        &roots,
        "review-ui",
        Setting::Set("override-model".into()),
        Setting::Set("high".into()),
    )
    .expect("set");
    let renamed = rename(&roots, "review-ui", "ui-review").expect("rename");
    assert_eq!(renamed, sandbox.home.path().join("agents/ui-review.md"));
    assert!(!sandbox.home.path().join("agents/review-ui.md").exists());
    assert!(resolve_from_roots("review-ui", None, sandbox.home.path()).is_err());
    let config = Config::load_strict().unwrap();
    assert!(!config.subagents.contains_key("review-ui"));
    assert_eq!(config.subagents["ui-review"].model.as_deref(), Some("override-model"));

    delete(&roots, "ui-review").expect("delete");
    assert!(!renamed.exists());
    assert!(!Config::load_strict().unwrap().subagents.contains_key("ui-review"));
}

#[test]
fn names_that_are_reserved_built_in_invalid_or_taken_are_refused() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();
    create(&roots, Scope::User, draft("review-ui")).unwrap();

    for (name, fragment) in [
        ("task", "reserved"),
        ("all", "reserved"),
        ("inherit", "reserved"),
        ("worker", "built-in"),
        ("Review", "Invalid subagent name"),
        ("-lead", "Invalid subagent name"),
        ("has space", "Invalid subagent name"),
        ("review-ui", "already exists"),
    ] {
        let error = create(&roots, Scope::User, draft(name)).expect_err(name).to_string();
        assert!(error.contains(fragment), "{name}: {error}");
    }
    let error = rename(&roots, "review-ui", "plan")
        .expect_err("rename onto a built-in")
        .to_string();
    assert!(error.contains("built-in"), "{error}");
    let empty_tools = Draft {
        tools: Some(Vec::new()),
        ..draft("no-tools")
    };
    let error = create(&roots, Scope::User, empty_tools)
        .expect_err("empty tools")
        .to_string();
    assert!(error.contains("at least one tool"), "{error}");
}

#[test]
fn a_built_in_is_edited_by_shadowing_and_restored_by_reset() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();
    Config::set_subagent_setting("worker", Some("worker-model"), None).unwrap();

    let error = delete(&roots, "worker")
        .expect_err("built-ins are not deleted")
        .to_string();
    assert!(error.contains("reset"), "{error}");
    let error = rename(&roots, "worker", "builder")
        .expect_err("built-ins are not renamed")
        .to_string();
    assert!(error.contains("built-in"), "{error}");

    let shadow = edit(
        &roots,
        "worker",
        Scope::User,
        Changes {
            prompt: Some("Implement carefully.".into()),
            ..Changes::default()
        },
    )
    .expect("edit a built-in");
    assert_eq!(shadow, sandbox.home.path().join("agents/worker.md"));
    let shadowed = resolve_from_roots("worker", None, sandbox.home.path()).unwrap();
    assert_eq!(shadowed.source, AgentDefinitionSource::User);
    assert_eq!(shadowed.prompt, "Implement carefully.");
    assert_eq!(
        shadowed.description.as_deref(),
        Some("Implements an agreed plan or a well-scoped change and verifies it")
    );

    let removed = reset(&roots, "worker", false).expect("reset");
    assert_eq!(removed, vec![shadow.clone()]);
    assert!(!shadow.exists());
    let restored = resolve_from_roots("worker", None, sandbox.home.path()).unwrap();
    assert_eq!(restored.source, AgentDefinitionSource::Bundled);
    assert!(!Config::load_strict().unwrap().subagents.contains_key("worker"));
}

#[test]
fn a_broken_copy_of_a_built_in_is_never_overwritten_and_reset_removes_it() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();
    let broken = sandbox.home.path().join("agents/worker.md");
    std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
    std::fs::write(&broken, "---\nname: worker\ndescription: never closed\nMY PROMPT\n").unwrap();

    let error = resolve_from_roots("worker", None, sandbox.home.path()).expect_err("a broken copy is reported");
    assert!(matches!(error, AgentDefinitionError::Unreadable { ref name, .. } if name == "worker"));

    let error = edit(
        &roots,
        "worker",
        Scope::User,
        Changes {
            prompt: Some("Replace it.".into()),
            ..Changes::default()
        },
    )
    .expect_err("the broken copy is not overwritten")
    .to_string();
    assert!(error.contains("reset"), "{error}");
    assert!(std::fs::read_to_string(&broken).unwrap().contains("MY PROMPT"));

    assert_eq!(reset(&roots, "worker", false).unwrap(), vec![broken.clone()]);
    assert!(!broken.exists());
    let restored = resolve_from_roots("worker", None, sandbox.home.path()).unwrap();
    assert_eq!(restored.source, AgentDefinitionSource::Bundled);
}

#[test]
fn a_project_definition_is_changed_in_its_own_file() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();
    let path = create(&roots, Scope::Project, draft("auditor")).expect("project create");
    assert_eq!(path, sandbox.project.path().join(".horon/agents/auditor.md"));

    edit(
        &roots,
        "auditor",
        Scope::User,
        Changes {
            description: Some("Audits dependencies".into()),
            ..Changes::default()
        },
    )
    .unwrap();
    let edited = resolve_from_roots("auditor", Some(sandbox.project.path()), sandbox.home.path()).unwrap();
    assert_eq!(edited.source, AgentDefinitionSource::Project);
    assert_eq!(edited.description.as_deref(), Some("Audits dependencies"));
    assert!(!sandbox.home.path().join("agents/auditor.md").exists());

    let hidden = Roots {
        project: None,
        home: sandbox.home.path().to_path_buf(),
    };
    assert!(create(&hidden, Scope::Project, draft("other")).is_err());
}

#[test]
fn set_validates_values_and_keeps_the_other_field() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();

    set(
        &roots,
        "tiny",
        Setting::Set("role:aux".into()),
        Setting::Set("low".into()),
    )
    .unwrap();
    set(&roots, "tiny", Setting::Keep, Setting::Set("inherit".into())).unwrap();
    let config = Config::load_strict().unwrap();
    assert_eq!(config.subagents["tiny"].model.as_deref(), Some("role:aux"));
    assert_eq!(config.subagents["tiny"].effort.as_deref(), Some("inherit"));

    set(&roots, "all", Setting::Set("task-model".into()), Setting::Keep).unwrap();
    assert_eq!(
        Config::load_strict().unwrap().agents.task_model.as_deref(),
        Some("task-model")
    );

    for (target, model, effort, fragment) in [
        (
            "nope",
            Setting::Set("m".into()),
            Setting::Keep,
            "Unknown subagent 'nope'",
        ),
        ("tiny", Setting::Set("role:image".into()), Setting::Keep, "Unknown role"),
        ("tiny", Setting::Set("two words".into()), Setting::Keep, "Invalid model"),
        ("tiny", Setting::Keep, Setting::Set("extreme".into()), "Invalid effort"),
    ] {
        let error = set(&roots, target, model, effort).expect_err(fragment).to_string();
        assert!(error.contains(fragment), "{error}");
    }
    let config = Config::load_strict().unwrap();
    assert_eq!(config.subagents["tiny"].model.as_deref(), Some("role:aux"));
    assert!(!config.subagents.contains_key("nope"));
}

#[test]
fn a_description_with_a_newline_and_a_rule_survives_a_round_trip() {
    let sandbox = Sandbox::new();
    let roots = sandbox.roots();
    let description = "Line one\n---\nname: hijack";
    create(
        &roots,
        Scope::User,
        Draft {
            description: description.into(),
            ..draft("tricky")
        },
    )
    .expect("create");

    let names: Vec<_> = discover_from_roots(None, sandbox.home.path())
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    assert!(names.contains(&"tricky".to_string()), "{names:?}");
    assert!(!names.contains(&"hijack".to_string()), "{names:?}");
    let read = resolve_from_roots("tricky", None, sandbox.home.path()).unwrap();
    assert_eq!(read.description.as_deref(), Some(description));
    assert_eq!(read.prompt, "Review the UI.");
}
