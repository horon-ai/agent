use super::*;

enum CompatibleStartupProfile {
    Named(String),
    Builtin(crate::provider_catalog::OpenAiCompatibleProfile),
}

impl MultiProvider {
    /// Mark this runtime as an explicit CLI/startup selection so
    /// `fork_for_new_session` preserves its active profile and model across
    /// new sessions.
    pub fn mark_initial_selection(&mut self) {
        self.initial_provider = Some(self.active_provider());
    }
    pub(super) fn spawn_post_auth_model_refresh(&self, provider: Arc<dyn Provider>, provider_label: &'static str) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            crate::logging::auth_event(
                "post_auth_model_refresh_skipped",
                provider_label,
                &[("reason", "no_tokio_runtime")],
            );
            return;
        };

        self.post_auth_refreshes_pending
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let pending = Arc::clone(&self.post_auth_refreshes_pending);

        handle.spawn(async move {
            struct PendingGuard(Arc<std::sync::atomic::AtomicUsize>);
            impl Drop for PendingGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                }
            }
            let _pending_guard = PendingGuard(pending);
            let refresh_started = std::time::Instant::now();
            crate::logging::auth_event("post_auth_model_refresh_started", provider_label, &[]);
            provider.invalidate_credentials().await;
            match provider.prefetch_models().await {
                Ok(()) => {
                    let duration_ms = refresh_started.elapsed().as_millis().to_string();
                    crate::logging::auth_event(
                        "post_auth_model_refresh_completed",
                        provider_label,
                        &[("duration_ms", duration_ms.as_str())],
                    );
                    crate::bus::Bus::global().publish_models_updated();
                }
                Err(err) => {
                    let reason = err.to_string();
                    let duration_ms = refresh_started.elapsed().as_millis().to_string();
                    crate::logging::auth_event(
                        "post_auth_model_refresh_failed",
                        provider_label,
                        &[("reason", reason.as_str()), ("duration_ms", duration_ms.as_str())],
                    );
                    crate::logging::info(&format!(
                        "Failed to refresh {} models after auth change: {}",
                        provider_label, err
                    ));
                }
            }
        });
    }

    pub(super) fn new_with_auth_status(auth_status: auth::AuthStatus) -> Self {
        // Earliest point every entry point (run, serve, acp) passes through.
        // Fetches the models.dev catalog before startup when the operator
        // enabled it and no catalog exists yet; a no-op otherwise and in test
        // builds.
        crate::model_pricing::ensure_fresh_at_startup();
        let provider_init_start = std::time::Instant::now();
        let cfg = crate::config::config();
        let provider_state = ProviderState::from_parts(cfg, &auth_status);
        let initial_provider = Self::initial_provider_from_env();
        let mut compatible_profile_to_install: Option<CompatibleStartupProfile> = None;

        if initial_provider.is_none() {
            let explicit_profile_lock = std::env::var_os("HORON_AGENT_PROVIDER_PROFILE_ACTIVE").is_some();
            let env_profile = [
                "HORON_AGENT_PROVIDER_PROFILE_NAME",
                "HORON_AGENT_NAMED_PROVIDER_PROFILE",
            ]
            .iter()
            .find_map(|key| match std::env::var(key) {
                Ok(value) => {
                    let trimmed = value.trim().to_string();
                    if trimmed.is_empty() { None } else { Some(trimmed) }
                }
                Err(_) => None,
            });

            if explicit_profile_lock && let Some(name) = env_profile {
                if cfg.providers.contains_key(&name) {
                    compatible_profile_to_install = Some(CompatibleStartupProfile::Named(name));
                } else if let Some(profile) = crate::provider_catalog::openai_compatible_profile_by_id(&name) {
                    compatible_profile_to_install = Some(CompatibleStartupProfile::Builtin(profile));
                }
            } else if let Some(selection) = provider_state.default_provider_selection() {
                match &selection {
                    selection::ConfigProviderSelection::OpenAiCompatibleProfile(profile_id) => {
                        if let Some(profile) = crate::provider_catalog::openai_compatible_profile_by_id(profile_id) {
                            crate::provider_catalog::apply_openai_compatible_profile_env(Some(profile));
                            compatible_profile_to_install = Some(CompatibleStartupProfile::Builtin(profile));
                        }
                    }
                    selection::ConfigProviderSelection::NamedProfile(profile_name, _) => {
                        match crate::provider_catalog::apply_named_provider_profile_env_from_config(profile_name, cfg) {
                            Ok(_) => {
                                compatible_profile_to_install =
                                    Some(CompatibleStartupProfile::Named(profile_name.clone()));
                            }
                            Err(err) => {
                                crate::logging::warn(&format!(
                                    "Failed to apply default provider profile '{}': {}",
                                    profile_name, err
                                ));
                            }
                        }
                    }
                    selection::ConfigProviderSelection::BuiltIn(_) => {}
                }
            } else if let Some(profile_name) = env_profile {
                if cfg.providers.contains_key(&profile_name) {
                    compatible_profile_to_install = Some(CompatibleStartupProfile::Named(profile_name));
                } else if let Some(profile) = crate::provider_catalog::openai_compatible_profile_by_id(&profile_name) {
                    compatible_profile_to_install = Some(CompatibleStartupProfile::Builtin(profile));
                }
            } else if let Ok(namespace) = std::env::var("HORON_AGENT_OPENROUTER_CACHE_NAMESPACE")
                && let Some(profile) = crate::provider_catalog::openai_compatible_profile_by_id(namespace.trim())
            {
                compatible_profile_to_install = Some(CompatibleStartupProfile::Builtin(profile));
            }
        }

        // Only direct OpenAI-compatible profile runtimes exist in this build;
        // the built-in OpenAI slot stays empty.
        let openai: Option<Arc<dyn Provider>> = None;

        let availability = ProviderAvailability {
            openai: openai.is_some(),
        };
        let mut active = Self::auto_default_provider(availability);

        if let Some(initial) = initial_provider {
            active = initial;
            let is_configured = availability.is_configured(initial);
            if is_configured {
                let display = if matches!(initial, ActiveProvider::OpenAI) {
                    crate::provider_catalog::active_openai_compatible_display_name()
                        .unwrap_or_else(|| Self::provider_key(initial).to_string())
                } else {
                    Self::provider_key(initial).to_string()
                };
                crate::logging::info(&format!("Using initial provider '{}' from CLI/environment", display));
            } else {
                crate::logging::warn(&format!(
                    "Initial provider '{}' is not configured; requests will fail until credentials are available or another model is selected",
                    Self::provider_key(initial)
                ));
            }
        }

        let result = Self {
            openai: RwLock::new(openai),
            openai_compatible_profiles: RwLock::new(Vec::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(active),
            startup_notices: RwLock::new(Vec::new()),
            initial_provider,
            catalog_scope: next_catalog_scope(),
            routes_memo: Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        if let Some(profile) = compatible_profile_to_install {
            let install_result = match profile {
                CompatibleStartupProfile::Named(name) => result.install_named_provider_profile(&name),
                CompatibleStartupProfile::Builtin(profile) => result.install_openai_compatible_profile(profile),
            };
            if let Err(err) = install_result {
                crate::logging::warn(&format!("Failed to initialize compatible provider profile: {err}"));
            }
        }

        if result.initial_provider.is_none()
            && let Some(pref) = provider_state.default_provider_key()
        {
            if let Some(selection) = provider_state.default_provider_selection() {
                let preferred = selection.active_provider();
                let is_configured = result.provider_slot_available(preferred);
                if is_configured {
                    result.set_active_provider(preferred);
                    crate::logging::info(&format!(
                        "Using preferred provider '{}' from config via {}",
                        pref,
                        provider_state
                            .preferred_provider_display_label()
                            .unwrap_or_else(|| selection.display_label())
                    ));
                } else {
                    crate::logging::warn(&format!(
                        "Preferred provider '{}' is not configured, using auto-detected default",
                        pref
                    ));
                }
            } else {
                crate::logging::warn(&format!(
                    "Unknown default_provider '{}' in config (expected: claude|openai|copilot|antigravity|gemini|cursor|bedrock|openrouter or an OpenAI-compatible profile such as deepseek|comtegra|zai|openai-compatible)",
                    pref
                ));
            }
        }

        // An explicit CLI/environment provider selection owns startup routing.
        // Applying the configured default model here can reactivate its configured
        // provider/profile before the caller pins a dual-auth credential mode.
        if result.initial_provider.is_none()
            && let Some(model) = provider_state.default_model()
        {
            if let Err(e) = result.set_config_default_model(model, provider_state.default_provider_key()) {
                crate::logging::warn(&format!("Failed to apply default_model '{}' from config: {}", model, e));
            } else {
                crate::logging::info(&format!("Applied default model '{}' from config", model));
            }
        }

        result.spawn_openai_catalog_refresh_if_needed();
        crate::logging::info(&format!(
            "[TIMING] provider_init: openai={}, total={}ms",
            result.execution_provider().is_some(),
            provider_init_start.elapsed().as_millis()
        ));
        result
    }

    pub(super) fn spawn_openai_catalog_refresh_if_needed(&self) {
        let Some(provider) = self.openai_provider() else {
            return;
        };
        if !begin_openai_model_catalog_refresh() {
            return;
        }

        tokio::spawn(async move {
            if let Err(err) = provider.prefetch_models().await {
                crate::logging::info(&format!(
                    "Failed to refresh OpenAI model catalog from provider bootstrap: {}",
                    err
                ));
            }
            finish_openai_model_catalog_refresh();
        });
    }

    /// Create a new MultiProvider, detecting available credentials
    pub fn new() -> Self {
        Self::new_with_auth_status(auth::AuthStatus::check())
    }

    /// Create a startup-optimized MultiProvider that avoids expensive auth probes.
    pub fn new_fast() -> Self {
        Self::new_with_auth_status(auth::AuthStatus::check_fast())
    }

    pub fn from_auth_status(auth_status: auth::AuthStatus) -> Self {
        Self::new_with_auth_status(auth_status)
    }

    /// Build a `MultiProvider` whose active runtime is the named
    /// `[providers.<name>]` profile from config.toml.
    ///
    /// The profile is resolved and installed immediately, so the returned
    /// provider is ready to serve `/chat/completions` without any environment
    /// projection step. A missing profile, an unsupported `type`, an invalid
    /// `base_url`, or a required API key that is absent is a named error.
    pub fn from_named_provider_profile(profile_name: &str) -> Result<Self> {
        let provider = Self::new_fast();
        provider.install_named_provider_profile(profile_name)?;
        Ok(provider)
    }

    /// Build a `MultiProvider` whose active runtime is one built-in
    /// `OpenAiCompatibleProfile`.
    pub fn from_openai_compatible_profile(profile: crate::provider_catalog::OpenAiCompatibleProfile) -> Result<Self> {
        let provider = Self::new_fast();
        provider.install_openai_compatible_profile(profile)?;
        Ok(provider)
    }

    fn install_named_provider_profile(&self, profile_name: &str) -> Result<()> {
        let config = crate::config::config()
            .providers
            .get(profile_name)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Unknown provider profile '{}'. Add [providers.{}] to config.toml.",
                    profile_name,
                    profile_name
                )
            })?;
        let runtime = external::build_named_openai_compatible_runtime(profile_name, &config)?;
        let registry = ProviderRegistry::new(self);
        registry.install_compatible_profile(profile_name.to_string(), Arc::clone(&runtime));
        registry.set_active_compatible_profile(profile_name.to_string());
        self.set_active_provider(ActiveProvider::OpenAI);
        Ok(())
    }

    fn install_openai_compatible_profile(
        &self,
        profile: crate::provider_catalog::OpenAiCompatibleProfile,
    ) -> Result<()> {
        let runtime = external::build_openai_compatible_profile_runtime(profile)?;
        let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
        let registry = ProviderRegistry::new(self);
        registry.install_compatible_profile(resolved.id.clone(), Arc::clone(&runtime));
        registry.set_active_compatible_profile(resolved.id);
        self.set_active_provider(ActiveProvider::OpenAI);
        Ok(())
    }

    /// Create with explicit initial provider preference
    pub fn with_preference(prefer_openai: bool) -> Self {
        let provider = Self::new();
        if provider.initial_provider.is_none() && prefer_openai && provider.openai_provider().is_some() {
            *provider.active.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = ActiveProvider::OpenAI;
        }
        provider
    }

    pub fn with_preference_fast(prefer_openai: bool) -> Self {
        let provider = Self::new_fast();
        if provider.initial_provider.is_none() && prefer_openai && provider.openai_provider().is_some() {
            *provider.active.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = ActiveProvider::OpenAI;
        }
        provider
    }

    pub(super) fn active_provider(&self) -> ActiveProvider {
        *self.active.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn fork_inner(&self) -> Arc<dyn Provider> {
        let current_model = self.model();
        let active = self.active_provider();

        // Nothing can create a built-in OpenAI runtime, so the slot is empty in
        // production. Preserve whatever it holds (tests inject a stub) by
        // forking the provider instead of rebuilding it.
        let openai = self.openai_provider().map(|provider| provider.fork());

        // Fork already-built OpenAI-compatible profiles instead of rebuilding
        // them from config, so sibling sessions share immutable profile
        // metadata and the converted `WireToolsCache`.
        let source_profiles = self
            .openai_compatible_profiles
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut compatible_profiles = Vec::new();
        if !source_profiles.is_empty() {
            compatible_profiles.reserve_exact(source_profiles.len());
            for (id, runtime) in source_profiles.iter() {
                compatible_profiles.push((Arc::clone(id), runtime.fork()));
            }
        }
        drop(source_profiles);
        let active_compatible = self
            .active_openai_compatible_profile
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let already_routed = active_compatible
            .as_deref()
            .is_some_and(|id| compatible_profiles.iter().any(|(key, _)| key.as_ref() == id));

        let provider = Self {
            openai: RwLock::new(openai),
            openai_compatible_profiles: RwLock::new(compatible_profiles),
            active_openai_compatible_profile: RwLock::new(active_compatible),
            active: RwLock::new(active),
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: self.initial_provider,
            catalog_scope: self.catalog_scope,
            routes_memo: Mutex::new(None),
            post_auth_refreshes_pending: Arc::clone(&self.post_auth_refreshes_pending),
        };

        provider.spawn_openai_catalog_refresh_if_needed();
        if !already_routed {
            let switch_request = self.fork_model_switch_request(active, &current_model);
            if let Err(error) = provider.set_model(&switch_request) {
                crate::logging::warn(&format!(
                    "Failed to restore model '{}' on forked provider: {error}",
                    switch_request
                ));
            }
        }
        Arc::new(provider)
    }

    pub(super) fn fork_for_new_session_inner(&self) -> Arc<dyn Provider> {
        let mut provider = Self::new_fast();
        provider.catalog_scope = self.catalog_scope;

        if self.initial_provider.is_some()
            || (provider.execution_provider().is_none() && self.execution_provider().is_some())
        {
            let active = self.active_provider();
            let current_model = self.model();
            let switch_request = self.fork_model_switch_request(active, &current_model);
            if let Err(error) = provider.set_model(&switch_request) {
                crate::logging::warn(&format!(
                    "Failed to preserve initial provider model '{}' for new session: {}",
                    switch_request, error
                ));
            }
        }

        Arc::new(provider)
    }
}
