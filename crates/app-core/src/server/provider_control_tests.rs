#![cfg_attr(test, allow(clippy::await_holding_lock))]
use super::*;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, ModelRoute, Provider};
use crate::tool::Registry;
use async_trait::async_trait;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::RwLock as StdRwLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex as StdMutex, MutexGuard as StdMutexGuard};

/// A live daemon inherits its environment at launch. When `SetApiKey` saves a
/// new key to the profile's env file, the stale inherited env var must not keep
/// winning at resolution time (issue #453).
#[tokio::test]
async fn notify_auth_changed_replaces_stale_process_api_key_with_saved_credential() {
    let _guard = EnvGuard::save(&[
        "OPENAI_API_KEY",
        "HORON_AGENT_OPENROUTER_API_BASE",
        "HORON_AGENT_OPENROUTER_API_KEY_NAME",
        "HORON_AGENT_OPENROUTER_ENV_FILE",
        "HORON_AGENT_OPENROUTER_CACHE_NAMESPACE",
        "HORON_AGENT_OPENROUTER_PROVIDER_FEATURES",
        "HORON_AGENT_OPENROUTER_TRANSPORT_STATE",
        "HORON_AGENT_OPENROUTER_ALLOW_NO_AUTH",
        "HORON_AGENT_OPENROUTER_MODEL_CATALOG",
        "HORON_AGENT_OPENROUTER_MODEL",
        "HORON_AGENT_OPENROUTER_STATIC_MODELS",
        "HORON_AGENT_OPENROUTER_AUTH_HEADER",
        "HORON_AGENT_OPENROUTER_AUTH_HEADER_NAME",
        "HORON_AGENT_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
        "HORON_AGENT_OPENROUTER_PROVIDER",
        "HORON_AGENT_OPENROUTER_NO_FALLBACK",
        "HORON_AGENT_NAMED_PROVIDER_PROFILE",
        "HORON_AGENT_PROVIDER_PROFILE_ACTIVE",
        "HORON_AGENT_PROVIDER_PROFILE_NAME",
    ]);
    crate::env::set_var("OPENAI_API_KEY", "stale-inherited-key");
    let config_dir = crate::storage::app_config_dir().expect("resolve app config dir");
    std::fs::create_dir_all(&config_dir).expect("create app config dir");
    std::fs::write(config_dir.join("openai.env"), "OPENAI_API_KEY=fresh-saved-key\n").expect("write saved credential");

    let provider: Arc<dyn Provider> = Arc::new(AuthChangeMockProvider::new());
    let agent = Arc::new(Mutex::new(Agent::new(provider.clone(), Registry::empty())));
    let session_id = agent.lock().await.session_id().to_string();
    let sessions = Arc::new(RwLock::new(HashMap::new()));
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut auth = crate::protocol::AuthChanged::new("openai-api");
    auth.credential_source = Some(crate::protocol::AuthCredentialSource::ApiKeyFile);
    auth.auth_method = Some(crate::protocol::AuthMethod::RemoteTuiPasteApiKey);

    handle_notify_auth_changed(
        73,
        None,
        Some(auth),
        false,
        &provider,
        &provider,
        &sessions,
        &session_id,
        &agent,
        &tx,
    )
    .await;

    assert_eq!(
        crate::provider_catalog::load_api_key_from_env_or_config("OPENAI_API_KEY", "openai.env").as_deref(),
        Some("fresh-saved-key"),
        "the saved credential must win over the stale inherited env var"
    );
}

#[derive(Default)]
struct AuthChangeMockState {
    logged_in: StdRwLock<bool>,
    selected_model: StdRwLock<Option<String>>,
    route_provider: StdRwLock<String>,
    route_api_method: StdRwLock<String>,
    routes_override: StdRwLock<Option<Vec<ModelRoute>>>,
    expose_selected_model_in_routes: StdRwLock<bool>,
    auth_refresh_delay_ms: AtomicUsize,
    auth_refresh_pending: AtomicUsize,
    complete_calls: AtomicUsize,
    complete_models: StdMutex<Vec<String>>,
}

struct AuthChangeMockProvider {
    state: Arc<AuthChangeMockState>,
}

impl AuthChangeMockProvider {
    fn new() -> Self {
        let state = AuthChangeMockState {
            route_provider: StdRwLock::new("MockAuth".to_string()),
            route_api_method: StdRwLock::new("mock-auth".to_string()),
            expose_selected_model_in_routes: StdRwLock::new(true),
            ..AuthChangeMockState::default()
        };
        Self { state: Arc::new(state) }
    }
}

#[async_trait]
impl Provider for AuthChangeMockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        self.state.complete_calls.fetch_add(1, Ordering::SeqCst);
        self.state.complete_models.lock().unwrap().push(self.model());
        let stream = futures::stream::iter([
            Ok(StreamEvent::TextDelta("ok".to_string())),
            Ok(StreamEvent::MessageEnd { stop_reason: None }),
        ]);
        Ok(Box::pin(stream) as Pin<Box<dyn futures::Stream<Item = _> + Send>>)
    }

    fn name(&self) -> &str {
        "mock-auth"
    }

    fn model(&self) -> String {
        if let Some(model) = self.state.selected_model.read().unwrap().clone() {
            return model;
        }

        if *self.state.logged_in.read().unwrap() {
            "logged-in-model".to_string()
        } else {
            "logged-out-model".to_string()
        }
    }

    fn available_models_display(&self) -> Vec<String> {
        if let Some(routes) = self.state.routes_override.read().unwrap().as_ref() {
            return routes.iter().map(|route| route.model.clone()).collect();
        }
        let mut models = if *self.state.logged_in.read().unwrap() {
            vec!["logged-in-model".to_string(), "second-model".to_string()]
        } else {
            vec!["logged-out-model".to_string()]
        };

        if *self.state.expose_selected_model_in_routes.read().unwrap()
            && let Some(model) = self.state.selected_model.read().unwrap().clone()
            && !models.iter().any(|candidate| candidate == &model)
        {
            models.insert(0, model);
        }

        models
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        self.available_models_display()
    }

    fn set_model(&self, model: &str) -> anyhow::Result<()> {
        let model = model.trim();
        let model = model.split_once(':').map(|(_, model)| model).unwrap_or(model).trim();
        if model.is_empty() {
            anyhow::bail!("model cannot be empty");
        }

        *self.state.selected_model.write().unwrap() = Some(model.to_string());
        Ok(())
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        if let Some(routes) = self.state.routes_override.read().unwrap().as_ref() {
            return routes.clone();
        }
        let provider = self.state.route_provider.read().unwrap().clone();
        let api_method = self.state.route_api_method.read().unwrap().clone();
        self.available_models_display()
            .into_iter()
            .map(|model| ModelRoute {
                model,
                provider: provider.clone(),
                api_method: api_method.clone(),
                available: true,
                detail: String::new(),
                usage: None,
                cheapness: None,
            })
            .collect()
    }

    fn on_auth_changed(&self) {
        let delay_ms = self.state.auth_refresh_delay_ms.load(Ordering::Acquire);
        if delay_ms == 0 {
            *self.state.logged_in.write().unwrap() = true;
            crate::bus::Bus::global().publish_models_updated();
            return;
        }

        self.state.auth_refresh_pending.store(1, Ordering::Release);
        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms as u64)).await;
            *state.logged_in.write().unwrap() = true;
            state.auth_refresh_pending.store(0, Ordering::Release);
            crate::bus::Bus::global().publish_models_updated();
        });
    }

    fn auth_model_refresh_pending(&self) -> bool {
        self.state.auth_refresh_pending.load(Ordering::Acquire) > 0
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            state: Arc::clone(&self.state),
        })
    }
}

/// Shared process-wide lock: env vars are global, so a private mutex here would
/// race every other env-mutating test (issue #593).
fn lock_env() -> StdMutexGuard<'static, ()> {
    crate::storage::lock_test_env()
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
    _temp_home: tempfile::TempDir,
    _lock: StdMutexGuard<'static, ()>,
}

impl EnvGuard {
    /// Save and clear the given env vars, and redirect `HORON_HOME` to a fresh
    /// empty temp dir for the lifetime of the guard.
    ///
    /// The temp home keeps these tests hermetic: provider activation reads
    /// on-disk model catalog caches (`~/.horon/cache/<profile>_models.json`) to
    /// pick a profile's newest default model, so without an isolated home the
    /// host's real caches leak in and a stale or non-chat model (e.g. Groq's
    /// `canopylabs/orpheus-*` TTS) can be auto-selected, breaking the test on
    /// developer machines while passing on clean CI.
    fn save(keys: &[&'static str]) -> Self {
        let lock = lock_env();
        let mut all_keys: Vec<&'static str> = keys.to_vec();
        if !all_keys.contains(&"HORON_HOME") {
            all_keys.push("HORON_HOME");
        }
        let saved = all_keys.iter().map(|key| (*key, std::env::var(key).ok())).collect();
        for key in &all_keys {
            crate::env::remove_var(key);
        }
        let temp_home = tempfile::tempdir().expect("create temp HORON_HOME");
        crate::env::set_var("HORON_HOME", temp_home.path());
        Self {
            saved,
            _temp_home: temp_home,
            _lock: lock,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            if let Some(value) = value {
                crate::env::set_var(key, value);
            } else {
                crate::env::remove_var(key);
            }
        }
    }
}
