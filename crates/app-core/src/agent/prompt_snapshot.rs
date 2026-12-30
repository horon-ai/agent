//! The prompt inputs an agent captures once per session boundary.
//!
//! AGENTS.md, the base prompt, native markdown rules, the prompt overlay, the
//! preferred-tools guidance and the skills list all feed the cached static
//! prefix. They are read when a session starts, is restored or cleared, or
//! moves to another working directory, and never between two requests of the
//! same session: a request that changed nothing reads no file, and a file
//! edited mid-session cannot move the prefix a provider has already cached.

use super::*;

#[derive(Default)]
pub(super) struct PromptToolCaches {
    pub(super) listed_tools_index: Option<ListedToolsIndex>,
    pub(super) static_token_estimate: Option<((usize, u64), usize)>,
    pub(super) eager_tools_signature: Option<EagerToolsSignatureCache>,
    pub(super) mcp_surface_eager: Option<bool>,
}

impl Agent {
    pub(super) fn refresh_agents_md_snapshot(&mut self) {
        let working_dir = self.session.working_dir.as_deref().map(std::path::Path::new);
        let (text, info) = crate::prompt::load_agents_md_files_from_dir(working_dir);
        self.agents_md_snapshot = shared_tools::share_agents_md_snapshot((text.map(shared_tools::share_str), info));
        self.refresh_static_prompt_sources();
        self.refresh_prompt_skills_snapshot();
    }

    /// Re-read the base prompt, native markdown rules, the overlay and the
    /// preferred-tools guidance for the session's current working directory.
    pub(super) fn refresh_static_prompt_sources(&mut self) {
        let working_dir = self.session.working_dir.as_deref().map(std::path::Path::new);
        let is_subagent = self.session.parent_id.is_some();
        horon_agent_base::rules::register_session_role(&self.session.id, is_subagent);
        self.persona_generation = crate::persona_session::generation();
        let (persona, mode) = crate::persona_session::resolve_for_session(&self.session.id, working_dir);
        crate::persona_session::record_applied(&self.session.id, working_dir, &persona);
        self.static_prompt_sources = shared_tools::share_static_prompt_sources(
            crate::prompt::StaticPromptSources::load_with_persona(working_dir, is_subagent, &persona, mode),
        );
        self.applied_persona_key = crate::persona_session::applied_key(&persona, mode);
    }

    /// Apply a persona change made since this agent last resolved its persona.
    ///
    /// Called at turn start, never mid-turn. Nothing is read unless a
    /// selection or a persona file changed through the daemon, and the cached
    /// static prefix moves only when the resolved persona actually differs.
    /// The base prompt, rules, overlay and preferred-tools files are not read
    /// again: the persona is re-applied to the captured sources.
    pub(crate) fn apply_persona_change(&mut self) {
        let generation = crate::persona_session::generation();
        if generation == self.persona_generation {
            return;
        }
        self.persona_generation = generation;
        let working_dir = self.session.working_dir.as_deref().map(std::path::Path::new);
        let (persona, mode) = crate::persona_session::resolve_for_session(&self.session.id, working_dir);
        crate::persona_session::record_applied(&self.session.id, working_dir, &persona);
        let key = crate::persona_session::applied_key(&persona, mode);
        if key == self.applied_persona_key {
            return;
        }
        let mut updated = (*self.static_prompt_sources).clone();
        updated.apply_persona(&persona, mode);
        self.static_prompt_sources = shared_tools::share_static_prompt_sources(updated);
        self.applied_persona_key = key;
    }

    /// Re-capture the frozen skills list and render its system-prompt section.
    /// Only called at session boundaries (new/restored session, working
    /// directory change), never mid-turn.
    pub(super) fn refresh_prompt_skills_snapshot(&mut self) {
        let is_subagent = self.session.parent_id.is_some();
        horon_agent_base::rules::register_session_role(&self.session.id, is_subagent);
        if is_subagent {
            let working_dir = self.session.working_dir.as_deref().map(std::path::Path::new);
            let mut updated = (*self.static_prompt_sources).clone();
            updated.reload_rules(working_dir, true);
            self.static_prompt_sources = shared_tools::share_static_prompt_sources(updated);
        }
        let skills = self.current_prompt_skill_infos();
        self.prompt_skills_section =
            crate::prompt::build_available_skills_section(&skills).map(shared_tools::share_str);
        self.refresh_subagent_roster();
        if skills.is_empty() {
            if let Some(cold) = self.cold.as_deref_mut() {
                cold.prompt_skills_snapshot.clear();
                cold.announced_skills.clear();
            }
        } else {
            let cold = self.cold_mut();
            cold.announced_skills = skills.iter().map(|skill| skill.name.clone()).collect();
            cold.prompt_skills_snapshot = skills;
        }
        self.announced_skills_scan_index = 0;
    }

    /// Re-capture the custom subagent roles the delegation guidance names.
    /// Called at session boundaries and after `/subagents` changes a definition.
    pub(crate) fn refresh_subagent_roster(&mut self) {
        self.subagent_roster = if self.session.parent_id.is_some() {
            None
        } else {
            let working_dir = self.session.working_dir.as_deref().map(std::path::Path::new);
            super::prompting::swarm_delegation::custom_roster(working_dir).map(shared_tools::share_str)
        };
    }

    /// The authored skills, without package entries.
    ///
    /// This is what the boundary snapshot and the late-skill reminder compare,
    /// so a package skill is announced by its prompt section alone instead of
    /// twice.
    pub(super) fn current_prompt_skill_infos(&self) -> Vec<crate::prompt::SkillInfo> {
        self.session_skills_snapshot()
            .offered()
            .iter()
            .map(Self::skill_info)
            .collect()
    }

    fn skill_info(skill: &&crate::skill::Skill) -> crate::prompt::SkillInfo {
        crate::prompt::SkillInfo {
            name: skill.name.clone(),
            description: skill.description.clone(),
        }
    }

    /// Global and project-local skills for this session, without packages.
    ///
    /// Global skills come from the process-wide shared registry; the
    /// project-local overlay is composed fresh from this session's workspace
    /// root so per-repo skills are session-scoped, immediately visible, and
    /// never leak across sessions (issue #457).
    pub(super) fn session_skills_snapshot(&self) -> std::sync::Arc<crate::skill::SkillRegistry> {
        let working_dir = self.session.working_dir.as_deref().map(std::path::Path::new);
        let effective = match self.registry.skills().try_read() {
            Ok(skills) => crate::skill::SkillRegistry::effective_for_working_dir(&skills, working_dir),
            Err(_) => crate::skill::SkillRegistry::effective_for_working_dir(&self.skills, working_dir),
        };
        std::sync::Arc::new(effective)
    }

    /// The skills this turn may use: the authored ones plus the packages'.
    ///
    /// Package skills come from the generation this turn captured, so they
    /// appear from the next turn after an install and disappear from the next
    /// turn after a removal. They are the lowest priority source: a name an
    /// authored skill already claims shadows the package entry.
    pub(super) fn current_skills_snapshot(&self) -> std::sync::Arc<crate::skill::SkillRegistry> {
        let package_text = self.package_text_resources();
        self.skills_snapshot_for(package_text.as_deref())
    }

    pub(super) fn skills_snapshot_for(
        &self,
        package_text: Option<&crate::packages::PackageTextResources>,
    ) -> std::sync::Arc<crate::skill::SkillRegistry> {
        let effective = self.session_skills_snapshot();
        match package_text {
            Some(resources) => {
                std::sync::Arc::new(crate::skill::SkillRegistry::with_package_skills(&effective, resources))
            }
            None => effective,
        }
    }

    /// The text resources of the packages this turn's snapshot lists.
    ///
    /// `None` before a turn captured a snapshot and on a home with no package,
    /// so a session without packages reads nothing here. The read goes through
    /// [`crate::packages::PackageTextResources::load`], which reuses an unchanged
    /// package's cached text and revalidates a replaced or tampered copy.
    pub(super) fn package_text_resources(&self) -> Option<std::sync::Arc<crate::packages::PackageTextResources>> {
        let session = crate::extensions::package_snapshot::for_session(&self.session.id)?;
        let snapshot = session.current()?;
        if snapshot.is_empty() {
            return None;
        }
        let resources =
            crate::packages::PackageTextResources::load(session.store(), snapshot.workspace(), snapshot.packages());
        if resources.is_empty() {
            return None;
        }
        Some(resources)
    }

    /// The "Available Skills" section for this request.
    ///
    /// Without a package skill this is the section frozen at the session
    /// boundary. With one, the list is re-rendered from the turn's snapshot, so
    /// a package installed or removed since the boundary is listed from the next
    /// turn while an unchanged package set renders the same bytes. Package skills
    /// are deliberately absent from the boundary snapshot and from the late-skill
    /// reminder: this section is the one place they are announced.
    pub(super) fn request_skills_section(
        &self,
        package_text: Option<&crate::packages::PackageTextResources>,
        skills_snapshot: Option<&crate::skill::SkillRegistry>,
    ) -> Option<std::borrow::Cow<'_, str>> {
        if let Some(section) = self.package_skills_section(package_text, skills_snapshot) {
            return Some(std::borrow::Cow::Owned(section));
        }
        self.prompt_skills_section.as_deref().map(std::borrow::Cow::Borrowed)
    }

    fn package_skills_section(
        &self,
        package_text: Option<&crate::packages::PackageTextResources>,
        skills_snapshot: Option<&crate::skill::SkillRegistry>,
    ) -> Option<String> {
        package_text?.skills().find(|skill| !skill.user_only)?;
        let owned;
        let snapshot = match skills_snapshot {
            Some(existing) => existing,
            None => {
                owned = self.skills_snapshot_for(package_text);
                &owned
            }
        };
        let infos = snapshot.offered().iter().map(Self::skill_info).collect::<Vec<_>>();
        crate::prompt::build_available_skills_section(&infos)
    }

    /// The prompt a command named, from the packages this turn's snapshot lists.
    ///
    /// Nothing on the prompt path calls this: a package prompt reaches a turn
    /// only because a command asked for it by name.
    pub fn package_prompt(&self, name: &str) -> Option<String> {
        let resources = self.package_text_resources()?;
        resources.prompt(name).map(str::to_owned)
    }

    /// Whether the listed-tools index has been stored, without copying it.
    pub(super) fn listed_tools_index_built(&self) -> bool {
        self.prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            .is_some_and(|caches| caches.listed_tools_index.is_some())
    }

    pub(super) fn store_listed_tools_index(&self, index: ListedToolsIndex) {
        self.prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_or_insert_with(Box::default)
            .listed_tools_index = Some(index);
    }

    pub(super) fn mcp_surface_eager_cached(&self) -> Option<bool> {
        self.prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            .and_then(|caches| caches.mcp_surface_eager)
    }

    pub(super) fn set_mcp_surface_eager_if_unset(&self, eager: bool) {
        let mut guard = self
            .prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let caches = guard.get_or_insert_with(Box::default);
        if caches.mcp_surface_eager.is_none() {
            caches.mcp_surface_eager = Some(eager);
        }
    }

    pub(super) fn clear_mcp_surface_eager(&self) {
        if let Some(caches) = self
            .prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref_mut()
        {
            caches.mcp_surface_eager = None;
        }
    }

    /// Whether the stored index names `mcp_search`, without cloning its rows.
    pub(super) fn listed_tools_names_mcp_surface(&self) -> Option<bool> {
        self.prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            .and_then(|caches| caches.listed_tools_index.as_ref())
            .map(|index| index.names_mcp_surface)
    }

    /// The rendered index section, when this session lists any tool.
    ///
    /// A session that reaches the prompt before anything built the index gets no
    /// section and a warning: guessing here would seed the cached prefix with a
    /// list the session never resolved, and staying silent would hide a missing
    /// call site.
    pub(crate) fn listed_tools_section(&self) -> Option<Arc<str>> {
        let slot = self
            .prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = slot.as_deref().and_then(|caches| caches.listed_tools_index.as_ref()) {
            return index.section.clone();
        }
        drop(slot);
        logging::warn("listed tools index not built before prompt");
        None
    }

    /// Cached hash, byte length, and count of eager tools for a locked
    /// `Arc<[ToolDefinition]>` snapshot.
    pub(super) fn eager_tools_signature(&self, tools: &Arc<[ToolDefinition]>) -> EagerToolsSignature {
        let mut guard = self
            .prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let caches = guard.get_or_insert_with(Box::default);
        if let Some(cached) = caches.eager_tools_signature.as_ref()
            && std::ptr::eq(cached.tools.as_ptr(), Arc::as_ptr(tools))
        {
            return cached.signature;
        }
        let signature = compute_eager_tools_signature(tools);
        caches.eager_tools_signature = Some(EagerToolsSignatureCache {
            tools: Arc::downgrade(tools),
            signature,
        });
        signature
    }

    /// Token estimate of the system prompt for the prefix log line.
    ///
    /// The static part is estimated once per distinct text and the turn
    /// context per request, so the sum can differ from one pass over the
    /// joined prompt by the rounding of one part.
    pub(super) fn system_prompt_token_estimate(&self, split: &crate::prompt::SplitSystemPrompt) -> usize {
        if split.static_part.is_empty() {
            return split.estimated_tokens();
        }
        let mut guard = self
            .prompt_tool_caches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let caches = guard.get_or_insert_with(Box::default);
        let identity = (
            split.static_part.len(),
            super::stable_hash::stable_hash_str(&split.static_part),
        );
        let static_tokens = match caches.static_token_estimate {
            Some((estimated, tokens)) if estimated == identity => tokens,
            _ => {
                let tokens = crate::util::estimate_tokens(&split.static_part);
                caches.static_token_estimate = Some((identity, tokens));
                tokens
            }
        };
        drop(guard);
        if split.dynamic_part.is_empty() {
            static_tokens
        } else {
            static_tokens + crate::util::estimate_tokens(&split.dynamic_part)
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct EagerToolsSignature {
    pub(crate) hash: u64,
    pub(crate) json_chars: usize,
    pub(crate) count: usize,
}

pub(crate) struct EagerToolsSignatureCache {
    tools: std::sync::Weak<[ToolDefinition]>,
    signature: EagerToolsSignature,
}

pub(crate) fn compute_eager_tools_signature(tools: &[ToolDefinition]) -> EagerToolsSignature {
    let eager_tools: Vec<_> = tools.iter().filter(|tool| !tool.defer_loading).collect();
    let (hash, json_chars) = super::stable_hash::stable_hash_and_json_len(&eager_tools);
    EagerToolsSignature {
        hash,
        json_chars,
        count: eager_tools.len(),
    }
}

/// The listed-tools index of a session: the prompt section rendered from its
/// rows when they were stored.
pub(crate) struct ListedToolsIndex {
    pub(super) names_mcp_surface: bool,
    pub(super) section: Option<Arc<str>>,
}

impl ListedToolsIndex {
    pub(super) fn new(rows: Vec<(String, String)>) -> Self {
        let names_mcp_surface = rows.iter().any(|(name, _)| name == "mcp_search");
        let section = crate::prompt::build_additional_tools_section(&rows).map(shared_tools::share_str);
        Self {
            names_mcp_surface,
            section,
        }
    }
}
