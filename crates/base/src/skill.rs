use anyhow::Result;
use horon_agent_time::{Duration, Timestamp};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(test))]
use std::sync::OnceLock;
use tokio::sync::RwLock;

mod body;
mod filter;
pub(crate) use body::FileStamp;
pub use filter::{NO_SKILLS_ENV, SKILLS_ALLOW_ENV, parse_patterns};
mod collision;
pub(crate) mod frontmatter;
mod invocation;
mod overlay_cache;
#[cfg(test)]
#[path = "skill/overlay_cache_tests.rs"]
mod overlay_cache_tests;
mod package_source;
mod sources;
#[cfg(test)]
#[path = "skill/sources_tests.rs"]
mod sources_tests;
#[cfg(test)]
#[path = "skill/tests/support.rs"]
mod test_support;
pub use invocation::SkillInvocation;
pub use sources::{describe_source, project_skill_paths};

use frontmatter::{AllowedTools, SkillFrontmatter};

tokio::task_local! {
    /// Project-local overlay already scanned for the request currently
    /// executing, keyed by the workspace root it was scanned for.
    ///
    /// Scoping it to one task keeps the sharing inside a single request: the
    /// next request starts outside the scope and therefore reads the disk
    /// again, so edits, deletions, and re-pointed symlinks stay visible and no
    /// mtime cache is trusted. The key stops a scope installed for one
    /// workspace from answering for another.
    static REQUEST_OVERLAY: (Option<PathBuf>, Arc<SkillRegistry>);
}

/// A skill definition from SKILL.md
///
/// Discovery reads only the frontmatter; the markdown body loads on first use
/// through [`Skill::body`]. The cache is shared behind an `Arc<Mutex<..>>`, so a
/// registry clone (a request snapshot or an overlay merge) shares both the
/// loaded text and the file identity that says when to read it again.
#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub allowed_tools: Option<Vec<String>>,
    /// `disable-model-invocation: true`: the model is not offered it, and it
    /// runs when the user names it.
    pub user_only: bool,
    pub path: PathBuf,
    body: body::BodyCache,
}

/// Registry of available skills
///
/// The map itself is shared behind an `Arc`, so a read snapshot is a refcount
/// bump rather than a copy of every entry. Mutation goes through
/// [`Arc::make_mut`], which copies the map only while a snapshot is alive.
#[derive(Debug, Default, Clone)]
pub struct SkillRegistry {
    skills: Arc<HashMap<String, Skill>>,
    collision_warnings: Arc<[String]>,
}

impl SkillRegistry {
    /// Process-wide shared mutable registry used by both `manage_skill` and
    /// direct slash invocation paths. Keeping a single registry prevents slash
    /// commands from seeing a stale startup-only skill snapshot after reloads.
    ///
    /// Holds GLOBAL skills only (the user rows of [`sources::SOURCES`]:
    /// `~/.horon/skills/`, `~/.agents/skills/`, and another tool's
    /// collection once its switch is on). Project-local skills are a
    /// per-session overlay composed at read time from the session's workspace
    /// root (issue #457); they must never enter this shared registry, and the
    /// daemon's startup cwd must never influence its contents.
    pub fn shared_registry() -> Arc<RwLock<Self>> {
        #[cfg(test)]
        {
            Arc::new(RwLock::new(Self::load_global().unwrap_or_default()))
        }

        #[cfg(not(test))]
        {
            static SHARED: OnceLock<Arc<RwLock<SkillRegistry>>> = OnceLock::new();
            SHARED
                .get_or_init(|| Arc::new(RwLock::new(SkillRegistry::load_global().unwrap_or_default())))
                .clone()
        }
    }

    /// Load a process-wide shared immutable snapshot of global skills for
    /// startup paths that only need read access.
    ///
    /// The snapshot shares the registry's entries and bodies: taking it is an
    /// `Arc` bump, never a copy of every skill body.
    pub fn shared_snapshot() -> Arc<Self> {
        #[cfg(test)]
        {
            Arc::new(Self::load_global().unwrap_or_default())
        }

        #[cfg(not(test))]
        {
            if let Ok(skills) = Self::shared_registry().try_read() {
                Arc::new(skills.clone())
            } else {
                Arc::new(SkillRegistry::load_global().unwrap_or_default())
            }
        }
    }

    /// Load skills from all standard locations
    pub fn load() -> Result<Self> {
        Self::load_for_working_dir(None)
    }

    /// Load only the user-level rows of [`sources::SOURCES`]: horon-agent's own
    /// `~/.horon/skills/`, `~/.agents/skills/`, and the collections other
    /// tools own once their switch is on.
    ///
    /// This is what the process-wide shared registry holds. Project-local
    /// skills are a per-session overlay resolved from the session's workspace
    /// root (issue #457), never from the daemon's startup cwd.
    pub fn load_global() -> Result<Self> {
        let mut registry = Self::default();
        sources::load_global(&mut registry);
        Ok(registry)
    }

    /// Load only the project-level rows of [`sources::SOURCES`] for a
    /// workspace root: `./.horon/skills/`, `./.claude/skills/`, and
    /// `./.agents/skills/`.
    ///
    /// Served from a per-workspace cache that is revalidated with `stat` on
    /// every call (see `overlay_cache`), so an edit, addition, deletion or
    /// re-pointed symlink is visible on the next call without a daemon
    /// restart, while an unchanged workspace reads no skill file at all. Two
    /// sessions in different repositories never see each other's project
    /// skills. `working_dir = None` resolves against the process cwd.
    pub fn load_project_overlay(working_dir: Option<&Path>) -> Result<Self> {
        Ok(overlay_cache::overlay(working_dir).as_ref().clone())
    }

    /// Forget the cached overlay of `working_dir`, so the next lookup rescans
    /// the workspace from disk.
    pub fn forget_project_overlay(working_dir: Option<&Path>) {
        overlay_cache::forget(working_dir);
    }

    /// Merge a project-local overlay into this registry. Overlay skills win
    /// over same-named global skills, mirroring the historical load order
    /// (project dirs loaded last).
    pub fn merge_overlay(&mut self, overlay: Self) {
        if !overlay.skills.is_empty() {
            Arc::make_mut(&mut self.skills).extend(Arc::unwrap_or_clone(overlay.skills));
        }
        if !overlay.collision_warnings.is_empty() {
            self.extend_collision_warnings(&overlay.collision_warnings);
        }
    }

    /// Compose an effective registry from an already-scanned overlay without
    /// touching the disk.
    ///
    /// Request paths call this with one [`Self::load_project_overlay`] result so
    /// a single request composes the session's skill set once and every lookup
    /// inside it shares the same entries.
    pub fn compose_overlay(base: &Self, overlay: Self) -> Self {
        let mut effective = base.clone();
        effective.merge_overlay(overlay);
        effective
    }

    /// Insert or replace one skill; `Arc::make_mut` keeps a handed-out snapshot untouched.
    pub(crate) fn insert_skill(&mut self, skill: Skill) {
        Arc::make_mut(&mut self.skills).insert(skill.name.clone(), skill);
    }

    fn remove_skill(&mut self, name: &str) -> Option<Skill> {
        Arc::make_mut(&mut self.skills).remove(name)
    }

    /// Effective skills for a session: shared global skills plus the
    /// project-local overlay for the session's workspace root.
    ///
    /// Inside [`Self::with_request_overlay`] the overlay is the one validated for
    /// that request. Outside any scope the cached overlay is revalidated with
    /// `stat`, which is what keeps the next request seeing the current files.
    pub fn effective_for_working_dir(base: &Self, working_dir: Option<&Path>) -> Self {
        if let Some(overlay) = Self::current_request_overlay(working_dir) {
            return Self::compose_overlay(base, overlay.as_ref().clone());
        }
        match Self::load_project_overlay(working_dir) {
            Ok(overlay) => Self::compose_overlay(base, overlay),
            Err(_) => base.clone(),
        }
    }

    /// Shared effective set for one request: the returned registry is a single
    /// immutable snapshot that every lookup in that request can hold.
    pub fn effective_for_working_dir_shared(base: &Self, working_dir: Option<&Path>) -> Arc<Self> {
        Arc::new(Self::effective_for_working_dir(base, working_dir))
    }

    /// Overlay scanned for this request when it matches `working_dir`.
    fn current_request_overlay(working_dir: Option<&Path>) -> Option<Arc<SkillRegistry>> {
        REQUEST_OVERLAY
            .try_with(|(scoped_dir, overlay)| (scoped_dir.as_deref() == working_dir).then(|| Arc::clone(overlay)))
            .ok()
            .flatten()
    }

    /// Run `body` with the project-local overlay for `working_dir` scanned
    /// once and shared by every skill lookup inside it.
    ///
    /// The scope ends with the future, so nothing is carried into the next
    /// request. Authorization decisions are not part of the overlay and are
    /// never cached here.
    pub async fn with_request_overlay<F, T>(working_dir: Option<&Path>, body: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        let overlay = overlay_cache::overlay(working_dir);
        REQUEST_OVERLAY
            .scope((working_dir.map(Path::to_path_buf), overlay), body)
            .await
    }

    /// Load skills from all standard locations, with project-local locations
    /// resolved against an optional active session working directory.
    pub fn load_for_working_dir(working_dir: Option<&Path>) -> Result<Self> {
        let mut registry = Self::load_global()?;
        registry.load_project_local_dirs(working_dir);
        Ok(registry)
    }

    /// Read the project rows of the source table into this registry.
    fn load_project_local_dirs(&mut self, working_dir: Option<&Path>) {
        sources::load_project(self, working_dir);
    }

    /// Parse a SKILL.md file
    fn parse_skill(path: &Path) -> Result<Skill> {
        Self::parse_skill_with_stats(path).map(|(skill, _stats)| skill)
    }

    fn parse_skill_with_stats(path: &Path) -> Result<(Skill, frontmatter::ReadStats)> {
        let parsed = Self::parse_skill_inner_with_stats(path);
        crate::unusable_files::note(crate::unusable_files::Kind::Skill, path, &parsed);
        parsed.map_err(|error| {
            crate::logging::warn(&format!("Failed to parse skill file '{}': {}", path.display(), error));
            error
        })
    }

    /// Parse a SKILL.md, returning what the frontmatter read actually cost.
    ///
    /// Discovery needs the metadata only: this reads the frontmatter and leaves
    /// the body on disk until [`Skill::body`] asks for it. The returned
    /// [`frontmatter::ReadStats`] is the caller's own measurement, which stays
    /// correct while other tests run in parallel.
    fn parse_skill_inner_with_stats(path: &Path) -> Result<(Skill, frontmatter::ReadStats)> {
        let (frontmatter, stats) = frontmatter::read_frontmatter(path)?;
        let user_only = frontmatter.user_only();
        let SkillFrontmatter {
            name,
            description,
            allowed_tools,
            ..
        } = frontmatter;

        let skill = Skill {
            name,
            description,
            allowed_tools: allowed_tools.map(AllowedTools::into_tools),
            user_only,
            path: path.to_path_buf(),
            body: body::new_cache(),
        };
        Ok((skill, stats))
    }

    /// Get a skill by name
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name).filter(|skill| filter::allows(name, &skill.name))
    }

    /// List all available skills, sorted by name. The `HashMap` iterates in a
    /// random order per instance, which would emit the "Available Skills" prompt
    /// section in different bytes and bust the strict-prefix KV cache.
    pub fn list(&self) -> Vec<&Skill> {
        let mut skills = filter::SkillFilter::from_env().select(&self.skills);
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        skills
    }

    /// The skills the model is told about: [`Self::list`] without those the
    /// author keeps for the user to start.
    pub fn offered(&self) -> Vec<&Skill> {
        let mut skills = self.list();
        skills.retain(|skill| !skill.user_only);
        skills
    }

    /// Reload one entry under the key it was asked for: a namespaced entry's
    /// frontmatter still carries the bare name, so storing by the parsed name
    /// would move it onto another source's key.
    pub fn reload(&mut self, name: &str) -> Result<bool> {
        let path = self.skills.get(name).map(|s| s.path.clone());

        if let Some(path) = path {
            match crate::restricted_paths::check_context_file(&path, None) {
                crate::restricted_paths::ContextFileCheck::Allowed => {
                    let mut skill = Self::parse_skill(&path)?;
                    skill.name = name.to_string();
                    self.insert_skill(skill);
                    Ok(true)
                }
                crate::restricted_paths::ContextFileCheck::Missing => {
                    // Skill file was deleted
                    self.remove_skill(name);
                    Ok(false)
                }
                crate::restricted_paths::ContextFileCheck::NotRegularFile => {
                    crate::logging::warn(&format!(
                        "Skills: removing '{name}' because {} is not a regular file",
                        path.display()
                    ));
                    self.remove_skill(name);
                    Ok(false)
                }
                crate::restricted_paths::ContextFileCheck::Restricted(pattern) => {
                    crate::logging::warn(&format!(
                        "Skills: removing '{name}' because {} matches [tools] restricted_paths '{pattern}'",
                        path.display()
                    ));
                    self.remove_skill(name);
                    Ok(false)
                }
            }
        } else {
            Ok(false)
        }
    }

    /// Reload all skills from all locations
    pub fn reload_all(&mut self) -> Result<usize> {
        self.reload_global()
    }

    /// Reload the shared global skill sources (plugins, `~/.horon/skills/`,
    /// `~/.agents/skills/`) into this registry.
    ///
    /// Project-local skills are intentionally NOT loaded here: they are a
    /// per-session overlay composed at read time via
    /// [`Self::effective_for_working_dir`], so one session's `reload_all`
    /// can never leak its project skills into the shared registry that other
    /// sessions see (issue #457).
    pub fn reload_global(&mut self) -> Result<usize> {
        // The available-skills list is embedded in the static system prompt,
        // so a reload that changes it legitimately invalidates warm KV cache
        // prefixes. Document it so the miss is attributed instead of alarmed.
        crate::cache_invalidation::record(
            "skill reload",
            "reloaded all skills; the skills list in the system prompt may have changed",
        );
        Arc::make_mut(&mut self.skills).clear();
        self.clear_collision_warnings();
        Ok(sources::load_global(self))
    }

    /// Return true if a skill with the given name is currently loaded.
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

/// A skill recommended/curated by horon-agent that the user may want to install.
#[derive(Debug, Clone, Copy)]
pub struct EndorsedSkill {
    /// Skill name (matches the `name` field in SKILL.md and the slash command).
    pub name: &'static str,
    /// One-line description of what the skill does.
    pub description: &'static str,
    /// Grouping label used to organize the endorsed list (e.g. "horon-agent",
    /// "NVIDIA CUDA-X").
    pub category: &'static str,
    /// Where users can get the skill (repo path, URL, or short note).
    pub source: &'static str,
    /// Optional install command/hint shown when the skill is not installed.
    pub install: Option<&'static str>,
}

impl EndorsedSkill {
    /// Human/model-facing source description with `~/.horon/...` resolved to
    /// `HORON_HOME` when overridden.
    pub fn display_source(&self) -> std::borrow::Cow<'static, str> {
        match self.source.strip_prefix("install into ~/.horon/") {
            Some(relative) => std::borrow::Cow::Owned(format!("install into {}", crate::storage::home_file(relative))),
            None => std::borrow::Cow::Borrowed(self.source),
        }
    }
}

/// Curated list of skills endorsed by horon-agent. Used by the `/skills` command to
/// show users which recommended skills they have installed and which they are
/// missing. This is the single source of truth for endorsed skills.
///
/// The NVIDIA CUDA-X entries mirror the official NVIDIA-verified catalog at
/// <https://github.com/NVIDIA/skills>; install them with
/// `npx skills add nvidia/skills --skill <name> --yes`.
pub const ENDORSED_SKILLS: &[EndorsedSkill] = &[
    EndorsedSkill {
        name: "optimization",
        description: "Improve performance, latency, throughput, memory usage, or general efficiency by defining metrics, measuring, attributing bottlenecks, and prioritizing macro-optimizations.",
        category: "horon-agent",
        source: "install into ~/.horon/skills/optimization/SKILL.md",
        install: None,
    },
    EndorsedSkill {
        name: "todo-planning-skill",
        description: "Create thorough, well-structured todo lists for long tasks, including reflection, static analysis, verification, and next-step updates.",
        category: "horon-agent",
        source: "bundled with horon-agent / Claude Code skills",
        install: None,
    },
    EndorsedSkill {
        name: "firefox-browser",
        description: "Control the user's Firefox browser with their logins and cookies intact to browse, fill forms, click, screenshot, and read authenticated pages.",
        category: "horon-agent",
        source: "bundled with horon-agent / Claude Code skills",
        install: None,
    },
    // Anthropic official skills (github.com/anthropics/skills, Apache-2.0).
    EndorsedSkill {
        name: "frontend-design",
        description: "Create distinctive, production-grade frontend interfaces with high design quality (web components, pages, apps). Generates creative, polished code that avoids generic AI aesthetics.",
        category: "Anthropic Design",
        source: "anthropics/skills (official Anthropic catalog)",
        install: Some(
            "npx skills add anthropics/skills --skill frontend-design --yes (or Claude Code: /plugin marketplace add anthropics/skills)",
        ),
    },
    // NVIDIA CUDA-X / GPU accelerated-computing skills from the official
    // NVIDIA-verified catalog (github.com/NVIDIA/skills).
    EndorsedSkill {
        name: "cuopt-developer",
        description: "Modify, build, test, debug, and contribute to NVIDIA cuOpt (C++/CUDA, Python, server, CI) — solver internals, PRs, DCO, and code conventions.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-developer --yes"),
    },
    EndorsedSkill {
        name: "cuopt-install",
        description: "Install NVIDIA cuOpt for Python, C, or server via pip, conda, or Docker, and verify the install.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-install --yes"),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-api-c",
        description: "Solve LP, MILP, and QP (beta) with the cuOpt C API for embedding optimization in C/C++.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-numerical-optimization-api-c --yes"),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-api-cli",
        description: "Solve LP, MILP, and QP (beta) with cuOpt from MPS files via the cuopt_cli command line.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-numerical-optimization-api-cli --yes"),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-api-python",
        description: "Solve LP, MILP, and QP (beta) with the cuOpt Python API — linear/quadratic objectives, integer variables, scheduling, portfolio, and least squares.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-numerical-optimization-api-python --yes"),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-formulation",
        description: "LP, MILP, and QP concepts and formulation patterns (parameters, constraints, decisions, objective). Concepts only; no API.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-numerical-optimization-formulation --yes"),
    },
    EndorsedSkill {
        name: "cuopt-routing-api-python",
        description: "Solve vehicle routing (VRP, TSP, PDP) with the cuOpt Python API.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-routing-api-python --yes"),
    },
    EndorsedSkill {
        name: "cuopt-routing-formulation",
        description: "Vehicle routing (VRP, TSP, PDP) problem types and data requirements. Domain concepts; no API or interface.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-routing-formulation --yes"),
    },
    EndorsedSkill {
        name: "cuopt-server-api-python",
        description: "Run the cuOpt REST server — start it, call endpoints, and use Python/curl client examples.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-server-api-python --yes"),
    },
    EndorsedSkill {
        name: "cuopt-server-common",
        description: "Understand what the cuOpt REST server does and how requests flow. Concepts only; no deploy or client code.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-server-common --yes"),
    },
    EndorsedSkill {
        name: "cuopt-user-rules",
        description: "Base rules for end users calling NVIDIA cuOpt (routing/LP/MILP/QP/install/server).",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-user-rules --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-install",
        description: "Install and verify NVIDIA cuPyNumeric (NumPy/SciPy on multi-node multi-GPU) for Python — requirements, commands, and verification.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-install --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-migration-readiness",
        description: "Assess NumPy code before porting to cuPyNumeric — which patterns scale on GPU, what must be refactored, and a READY/REFACTOR/NOT-RECOMMENDED verdict.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-migration-readiness --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-hdf5",
        description: "Read and write large cuPyNumeric arrays to HDF5 with Legate's parallel, distributed HDF5 I/O (legate.io.hdf5), including GPUDirect Storage.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-hdf5 --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-parallel-data-load",
        description: "Load sharded on-disk datasets (.npy, Parquet/Arrow, raw binary, sharded HDF5) into a distributed cuPyNumeric ndarray via manual partition + leaf task launch.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-parallel-data-load --yes"),
    },
    EndorsedSkill {
        name: "accelerated-computing-cudf",
        description: "Official NVIDIA guidance for cuDF GPU DataFrames, pandas acceleration, dask-cuDF, ETL, joins, groupby, CSV/Parquet I/O, and multi-GPU DataFrame workloads.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill accelerated-computing-cudf --yes"),
    },
    EndorsedSkill {
        name: "cudaq-guide",
        description: "NVIDIA CUDA-Q (CUDA Quantum) onboarding guide for installation, test programs, GPU simulation, QPU hardware, and quantum applications.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cudaq-guide --yes"),
    },
    EndorsedSkill {
        name: "tilegym-adding-cutile-kernel",
        description: "Add a new cuTile GPU kernel operator to NVIDIA TileGym — dispatch registration, cuTile backend implementation, exports, tests, and benchmarks.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill tilegym-adding-cutile-kernel --yes"),
    },
];

/// Return the curated list of skills endorsed by horon-agent.
pub fn endorsed_skills() -> &'static [EndorsedSkill] {
    ENDORSED_SKILLS
}

impl Skill {
    /// The markdown body, read from disk the first time it is asked for.
    ///
    /// Repeated calls stat the file once and reuse the cached text while the
    /// file identity is unchanged, so a warm lookup never reads the bytes again.
    /// A changed file (including a same-size edit with the mtime restored) or a
    /// deleted one is re-read or reported instead of silently serving old text.
    pub fn body(&self) -> Result<Arc<str>> {
        body::load(&self.path, &self.body)
    }

    /// Get the full prompt content for this skill
    pub fn get_prompt(&self) -> Result<String> {
        let body = self.body()?;
        Ok(Self::render_prompt(&self.name, &self.description, &body))
    }

    pub fn as_memory_entry(&self) -> Result<crate::memory::MemoryEntry> {
        let prompt = self.get_prompt()?;
        let now = Timestamp::now() - Duration::days(365);
        let mut entry = crate::memory::MemoryEntry::new(
            crate::memory::MemoryCategory::Custom("Skills".to_string()),
            format!("Use skill `/{} ` when relevant.\n\n{}", self.name, prompt),
        )
        .with_id(format!("skill:{}", self.name))
        .with_tags(vec!["skill".to_string(), self.name.clone()])
        .with_source("skill_registry")
        .with_trust(crate::memory::TrustLevel::Medium)
        .with_timestamps(now, now);
        // Use the search text built with the body, rather than the tag-derived one.
        entry.search_text = body::with_cached(&self.path, &self.body, |cached, _read| {
            cached
                .search_text(|| build_skill_search_text(&self.name, &self.description, cached.body()))
                .to_string()
        })?;
        Ok(entry)
    }

    fn render_prompt(name: &str, description: &str, body: &str) -> String {
        format!("# Skill: {name}\n\n{description}\n\n{body}")
    }
}

fn build_skill_search_text(name: &str, description: &str, content: &str) -> String {
    normalize_skill_search_text(&format!("{}\n{}\n{}", name, description, content))
}

fn normalize_skill_search_text(text: &str) -> String {
    // Single pass: lowercase, map non-alphanumerics to separators, and
    // collapse whitespace runs. Equivalent to lowercase -> map -> split -> join.
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else {
            pending_space = true;
        }
    }
    out
}
