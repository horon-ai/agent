//! Metered USD spend tracker matching `packages/tern-plugin/usage.py:Spend`.

use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;

const MAX_PRICING_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(in crate::cli::acp) struct TokenCounts {
    pub(in crate::cli::acp) input: u64,
    pub(in crate::cli::acp) output: u64,
    pub(in crate::cli::acp) cache_read: Option<u64>,
    pub(in crate::cli::acp) cache_creation: Option<u64>,
}

/// Cumulative USD spend tracker for a Tern ACP session.
pub(super) struct SpendTracker {
    pricing_path: Option<PathBuf>,
    provider: String,
    profile: String,
    model: String,
    price: Option<ModelPrice>,
    total_usd: f64,
}

#[derive(Clone, Copy)]
struct ModelPrice {
    input_usd_per_mtok: Option<f64>,
    output_usd_per_mtok: Option<f64>,
    cache_read_usd_per_mtok: Option<f64>,
    cache_write_usd_per_mtok: Option<f64>,
}

impl SpendTracker {
    pub(super) fn new(home: Option<PathBuf>) -> Self {
        Self {
            pricing_path: home.map(|h| h.join("cache").join("models_dev_pricing.json")),
            provider: String::new(),
            profile: String::new(),
            model: String::new(),
            price: None,
            total_usd: 0.0,
        }
    }

    pub(super) fn select(&mut self, provider: &str, profile: Option<&str>, model: &str) {
        let profile = profile.unwrap_or("");
        if model.is_empty() || (model == self.model && provider == self.provider && profile == self.profile) {
            return;
        }
        self.provider = provider.to_owned();
        self.profile = profile.to_owned();
        self.model = model.to_owned();
        self.price = self.load_price(provider, profile, model);
    }

    fn load_price(&self, provider: &str, profile: &str, model: &str) -> Option<ModelPrice> {
        let path = self.pricing_path.as_deref()?;
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_PRICING_BYTES => meta,
            _ => return None,
        };
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        let Ok(file) = File::open(path) else {
            return None;
        };
        if file.take(MAX_PRICING_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_PRICING_BYTES {
            return None;
        }
        let Ok(root) = serde_json::from_slice::<Value>(&bytes) else {
            return None;
        };
        let providers = root.get("providers")?.as_object()?;
        let candidates = [profile, provider.strip_prefix("openai-compatible:").unwrap_or(provider)];
        let mut entry = None;
        for raw_candidate in candidates {
            if raw_candidate.is_empty() {
                continue;
            }
            let lower = raw_candidate.to_ascii_lowercase();
            let mapped = match lower.as_str() {
                "claude" => "anthropic",
                "gemini" => "google",
                other => other,
            };
            let table = providers
                .get(mapped)
                .or_else(|| providers.get(raw_candidate))
                .and_then(Value::as_object);
            let Some(table) = table else {
                continue;
            };
            entry = table.get(model).or_else(|| {
                let (vendor, bare) = model.split_once('/')?;
                ((vendor.eq_ignore_ascii_case(raw_candidate) || vendor.eq_ignore_ascii_case(mapped))
                    && !bare.is_empty())
                .then(|| table.get(bare))?
            });
            if entry.is_some() {
                break;
            }
        }
        let obj = entry?.as_object()?;
        Some(ModelPrice {
            input_usd_per_mtok: valid_rate(obj.get("input_usd_per_mtok")),
            output_usd_per_mtok: valid_rate(obj.get("output_usd_per_mtok")),
            cache_read_usd_per_mtok: valid_rate(obj.get("cache_read_usd_per_mtok")),
            cache_write_usd_per_mtok: valid_rate(obj.get("cache_write_usd_per_mtok")),
        })
    }

    pub(super) fn record(&mut self, counts: TokenCounts) -> Option<Value> {
        let price = self.price?;
        let read = counts.cache_read.unwrap_or(0);
        let write = counts.cache_creation.unwrap_or(0);
        let incoming = if self.provider.eq_ignore_ascii_case("openai")
            || self.profile.eq_ignore_ascii_case("openai")
            || self.model.starts_with("openai/")
            || (write == 0 && read <= counts.input)
        {
            counts.input.saturating_sub(read).saturating_sub(write)
        } else {
            counts.input
        };
        let mut cost = 0.0_f64;
        for (count, rate) in [
            (incoming, price.input_usd_per_mtok),
            (counts.output, price.output_usd_per_mtok),
            (read, price.cache_read_usd_per_mtok),
            (write, price.cache_write_usd_per_mtok),
        ] {
            if count > 0 {
                let per_mtok = rate?;
                cost += (count as f64) * per_mtok / 1_000_000.0;
            }
        }
        if !cost.is_finite() {
            return None;
        }
        self.total_usd += cost;
        Some(json!({ "currency": "USD", "amount": self.total_usd }))
    }
}

fn valid_rate(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && (0.0..1e18).contains(&n)).then_some(n)
}
