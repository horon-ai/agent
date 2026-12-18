//! Shared, single-flight processing for daemon-owned model catalog broadcasts.
use super::available_models_dedup::available_models_dedup_key;
use crate::agent::Agent;
use crate::protocol::ServerEvent;
use horon_agent_provider_core::ModelCatalogSnapshot;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(60);
const MAX_ENTRIES: usize = 128;
const MAX_LIVE_BYTES: usize = 64 * 1024;

pub(super) struct Catalog {
    pub event: ServerEvent,
    pub dedup_key: Arc<str>,
    pub encoded_len: usize,
    slim: Option<ServerEvent>,
}

fn encoded_event_len(event: &ServerEvent) -> usize {
    struct ByteCounter(usize);
    impl std::io::Write for ByteCounter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = ByteCounter(0);
    match serde_json::to_writer(&mut counter, event) {
        Ok(()) => counter.0 + 1,
        Err(_) => 3,
    }
}

impl Catalog {
    pub(super) fn new(snapshot: ModelCatalogSnapshot) -> Self {
        let event = ServerEvent::AvailableModelsUpdated {
            provider_name: snapshot.provider_name,
            provider_model: snapshot.provider_model,
            available_models: snapshot.available_models,
            available_model_routes: snapshot.model_routes,
            identity: None,
        };
        let dedup_key = Arc::from(available_models_dedup_key(&event));
        let encoded_len = encoded_event_len(&event);
        let slim = if encoded_len > MAX_LIVE_BYTES {
            let slim = match &event {
                ServerEvent::AvailableModelsUpdated {
                    provider_name,
                    provider_model,
                    available_models,
                    ..
                } => ServerEvent::AvailableModelsUpdated {
                    provider_name: provider_name.clone(),
                    provider_model: provider_model.clone(),
                    available_models: available_models.clone(),
                    available_model_routes: Vec::new(),
                    identity: None,
                },
                _ => event.clone(),
            };
            (encoded_event_len(&slim) <= MAX_LIVE_BYTES).then_some(slim)
        } else {
            None
        };
        Self {
            event,
            dedup_key,
            encoded_len,
            slim,
        }
    }

    pub fn live_event(&self) -> Option<&ServerEvent> {
        if self.encoded_len <= MAX_LIVE_BYTES {
            Some(&self.event)
        } else {
            self.slim.as_ref()
        }
    }

    pub fn snapshot(&self) -> ModelCatalogSnapshot {
        match &self.event {
            ServerEvent::AvailableModelsUpdated {
                provider_name,
                provider_model,
                available_models,
                available_model_routes,
                ..
            } => ModelCatalogSnapshot::new(
                provider_name.clone(),
                provider_model.clone(),
                available_models.clone(),
                available_model_routes.clone(),
            ),
            _ => ModelCatalogSnapshot::default(),
        }
    }
}

struct Entry {
    built_at: Instant,
    catalog: Arc<Catalog>,
}
#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    hits: u64,
    builds: u64,
}

impl Cache {
    fn get_fresh(&mut self, key: &str) -> Option<Arc<Catalog>> {
        let entry = self.entries.get(key)?;
        if entry.built_at.elapsed() >= TTL {
            return None;
        }
        self.hits += 1;
        Some(Arc::clone(&entry.catalog))
    }

    fn get(&mut self, key: Option<String>, build: impl FnOnce() -> ModelCatalogSnapshot) -> Arc<Catalog> {
        if let Some(key) = key.as_deref()
            && let Some(hit) = self.get_fresh(key)
        {
            return hit;
        }
        self.builds += 1;
        let catalog = Arc::new(Catalog::new(build()));
        if let Some(key) = key {
            self.entries.retain(|_, entry| entry.built_at.elapsed() < TTL);
            if self.entries.len() >= MAX_ENTRIES
                && let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.built_at)
                    .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest);
            }
            self.entries.insert(
                key,
                Entry {
                    built_at: Instant::now(),
                    catalog: Arc::clone(&catalog),
                },
            );
        }
        catalog
    }
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));

fn provider_key(provider: &dyn crate::provider::Provider) -> Option<String> {
    let identity = provider.catalog_sharing_identity()?;
    Some(format!(
        "{identity:?}/{:?}",
        crate::model_usage::catalog_usage_revision()
    ))
}

fn provider_snapshot(provider: &dyn crate::provider::Provider) -> ModelCatalogSnapshot {
    let model = provider.model();
    let provider_model = match provider.explicit_provider_pin_for_current_model() {
        Some(pin) => format!("{model}@{pin}"),
        None => model,
    };
    let mut model_routes = provider.model_routes();
    crate::model_usage::enrich_routes(&mut model_routes);
    ModelCatalogSnapshot::new(
        Some(provider.display_name()),
        Some(provider_model),
        provider.available_models_display(),
        model_routes,
    )
}

fn lookup(
    mut key_fn: impl FnMut() -> Option<String>,
    mut build_fn: impl FnMut() -> ModelCatalogSnapshot,
) -> Arc<Catalog> {
    // Keep the mutex across the build: concurrent clients wait for one leader
    // instead of each enriching/encoding the same catalog on a miss.
    for _ in 0..3 {
        let before = key_fn();
        let catalog = {
            let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(key) = before.as_deref()
                && let Some(hit) = cache.get_fresh(key)
            {
                return hit;
            }
            cache.get(before.clone(), &mut build_fn)
        };
        // Provider/catalog refreshes and usage writes can race the build. Never
        // return a memo whose declared inputs changed while it was being built.
        if before == key_fn() {
            return catalog;
        }
    }
    Arc::new(Catalog::new(build_fn()))
}

pub(super) fn for_provider(provider: &dyn crate::provider::Provider) -> Arc<Catalog> {
    lookup(|| provider_key(provider), || provider_snapshot(provider))
}

pub(super) fn for_agent(agent: &Agent) -> Arc<Catalog> {
    let provider = agent.provider_handle();
    lookup(|| provider_key(provider.as_ref()), || agent.model_catalog_snapshot())
}

pub(super) fn stats() -> serde_json::Value {
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    serde_json::json!({"entries": cache.entries.len(), "hits": cache.hits, "builds": cache.builds})
}

pub(super) fn invalidate() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).entries.clear();
}
