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

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(model: &str) -> ModelCatalogSnapshot {
        ModelCatalogSnapshot::new(Some("test".into()), Some(model.into()), vec![model.into()], vec![])
    }
    #[test]
    fn equivalent_clients_share_processing_and_identity_changes_rebuild() {
        let mut cache = Cache::default();
        let first = cache.get(Some("auth1/catalog1/usage1/model1".into()), || snapshot("model1"));
        for _ in 0..100 {
            let next = cache.get(Some("auth1/catalog1/usage1/model1".into()), || {
                panic!("rebuilt equivalent catalog")
            });
            assert!(Arc::ptr_eq(&first, &next));
            assert!(Arc::ptr_eq(&first.dedup_key, &next.dedup_key));
        }
        for key in ["auth2", "catalog2", "usage2", "model2"] {
            let changed = cache.get(Some(key.into()), || snapshot(key));
            assert!(!Arc::ptr_eq(&first, &changed));
        }
        assert_eq!((cache.builds, cache.hits), (5, 100));
    }
    #[test]
    fn simultaneous_clients_single_flight_the_catalog_build() {
        let cache = Arc::new(Mutex::new(Cache::default()));
        let barrier = Arc::new(std::sync::Barrier::new(16));
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    cache.lock().unwrap().get(Some("shared".into()), || snapshot("model"))
                })
            })
            .collect();
        let catalogs: Vec<_> = threads.into_iter().map(|thread| thread.join().unwrap()).collect();
        for catalog in &catalogs {
            assert!(Arc::ptr_eq(&catalogs[0], catalog));
        }
        let cache = cache.lock().unwrap();
        assert_eq!((cache.builds, cache.hits), (1, 15));
    }

    #[test]
    fn providers_without_explicit_identity_never_share() {
        let mut cache = Cache::default();
        let first = cache.get(None, || snapshot("one"));
        let next = cache.get(None, || snapshot("two"));
        assert!(!Arc::ptr_eq(&first, &next));
        assert!(cache.entries.is_empty());
    }
    #[test]
    fn expired_and_invalidated_entries_rebuild_and_cache_is_bounded() {
        let mut cache = Cache::default();
        cache.get(Some("one".into()), || snapshot("one"));
        cache.entries.get_mut("one").unwrap().built_at = Instant::now() - TTL;
        cache.get(Some("one".into()), || snapshot("new"));
        assert_eq!(cache.builds, 2);
        cache.entries.clear();
        cache.get(Some("one".into()), || snapshot("invalidated"));
        assert_eq!(cache.builds, 3);
        for i in 0..MAX_ENTRIES + 5 {
            cache.get(Some(i.to_string()), || snapshot("model"));
        }
        assert_eq!(cache.entries.len(), MAX_ENTRIES);
    }
    #[test]
    fn oversized_catalog_preserves_names_in_live_payload() {
        let mut full = snapshot("one");
        full.model_routes = vec![crate::provider::ModelRoute {
            model: "one".into(),
            provider: "test".into(),
            api_method: "test".into(),
            available: true,
            detail: "x".repeat(MAX_LIVE_BYTES),
            usage: None,
            cheapness: None,
        }];
        let catalog = Catalog::new(full);
        assert!(catalog.encoded_len > MAX_LIVE_BYTES);
        let Some(ServerEvent::AvailableModelsUpdated {
            available_models,
            available_model_routes,
            ..
        }) = catalog.live_event()
        else {
            panic!("no slim payload")
        };
        assert_eq!(available_models, &["one"]);
        assert!(available_model_routes.is_empty());
        assert_eq!(catalog.snapshot().model_routes.len(), 1);
    }
}
