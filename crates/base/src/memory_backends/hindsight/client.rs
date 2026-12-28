//! HTTP client for the remote Hindsight memory server (`/v1/default/banks/{bank_id}...`).

use crate::config::{HindsightBudget, HindsightConfig};
use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HindsightHttpError {
    pub status: StatusCode,
    pub body: String,
}

impl std::fmt::Display for HindsightHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Hindsight HTTP {}: {}", self.status, self.body)
    }
}

impl std::error::Error for HindsightHttpError {}

impl HindsightHttpError {
    /// Permanent client rejection statuses that should move an outbox batch to quarantine.
    pub fn is_quarantine_status(&self) -> bool {
        matches!(
            self.status,
            StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE | StatusCode::UNPROCESSABLE_ENTITY
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HindsightRetainPayloadItem {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Deserialize a field that the Hindsight API may send as an explicit `null`
/// (`tags`, `type`, `source_query`, ...) into its type default instead of
/// failing and dropping the whole result.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    match Option::<T>::deserialize(deserializer)? {
        Some(value) => Ok(value),
        None => Ok(T::default()),
    }
}

/// Ranking scores returned by current Hindsight servers; `final` is the
/// combined score older servers exposed as the top-level `score`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HindsightRecallScores {
    #[serde(default, rename = "final", deserialize_with = "null_as_default")]
    pub final_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HindsightRecallResultItem {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: String,
    #[serde(default, alias = "text", deserialize_with = "null_as_default")]
    pub content: String,
    #[serde(default, alias = "type", deserialize_with = "null_as_default")]
    pub memory_type: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub score: f64,
    #[serde(default)]
    pub scores: Option<HindsightRecallScores>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MentalModelTrigger {
    #[serde(default, deserialize_with = "null_as_default")]
    pub mode: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub refresh_after_consolidation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_refresh_cron: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MentalModelRecord {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub source_query: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub content: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MentalModelHistoryEntry {
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub content: String,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HindsightApi {
    api_url: String,
    api_token: Option<String>,
    request_timeout_ms: u64,
    recall_timeout_ms: u64,
    reflect_timeout_ms: u64,
    retain_timeout_ms: u64,
}

pub struct HindsightRecallRequest<'a> {
    pub bank_id: &'a str,
    pub query: &'a str,
    pub types: &'a [String],
    pub max_tokens: usize,
    pub budget: HindsightBudget,
    pub tags: &'a [String],
    pub tags_match: Option<&'a str>,
}

pub struct CreateMentalModelRequest<'a> {
    pub bank_id: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub source_query: &'a str,
    pub tags: &'a [String],
    pub max_tokens: usize,
    pub trigger: Option<&'a MentalModelTrigger>,
}

impl HindsightApi {
    pub fn from_config(config: &HindsightConfig) -> Self {
        Self {
            api_url: config.api_url.trim().trim_end_matches('/').to_string(),
            api_token: config
                .api_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            request_timeout_ms: config.request_timeout_ms.max(1000),
            recall_timeout_ms: config.recall_timeout_ms.max(1000),
            reflect_timeout_ms: config.reflect_timeout_ms.max(1000),
            retain_timeout_ms: config.retain_timeout_ms.max(1000),
        }
    }

    pub fn api_url(&self) -> &str {
        &self.api_url
    }

    fn bank_base(&self, bank_id: &str) -> String {
        format!("{}/v1/default/banks/{}", self.api_url, url_encode_segment(bank_id))
    }

    fn build_client(&self, timeout_ms: u64) -> Result<reqwest::Client> {
        Ok(horon_agent_provider_core::http_tls::client_builder(&self.api_url)
            .timeout(Duration::from_millis(timeout_ms))
            .build()?)
    }

    fn with_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.api_token.as_deref() {
            Some(token) => req.bearer_auth(token),
            None => req,
        }
    }

    async fn send_json(&self, req: reqwest::RequestBuilder) -> Result<Value> {
        let resp = self
            .with_auth(req)
            .send()
            .await
            .context("Hindsight HTTP request failed")?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_else(|_| String::new());
        if !status.is_success() {
            return Err(anyhow!(HindsightHttpError { status, body }));
        }
        if body.trim().is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&body).or_else(|_| Ok(json!({ "raw": body })))
    }

    pub async fn ensure_bank(
        &self,
        bank_id: &str,
        reflect_mission: Option<&str>,
        retain_mission: Option<&str>,
    ) -> Result<Value> {
        let client = self.build_client(self.request_timeout_ms)?;
        let mut payload = serde_json::Map::new();
        if let Some(m) = reflect_mission.map(str::trim).filter(|s| !s.is_empty()) {
            payload.insert("reflect_mission".to_string(), Value::String(m.to_string()));
        }
        if let Some(m) = retain_mission.map(str::trim).filter(|s| !s.is_empty()) {
            payload.insert("retain_mission".to_string(), Value::String(m.to_string()));
        }
        let req = client.put(self.bank_base(bank_id)).json(&Value::Object(payload));
        self.send_json(req).await
    }

    pub async fn retain_batch(
        &self,
        bank_id: &str,
        items: &[HindsightRetainPayloadItem],
        document_tags: &[String],
        async_mode: bool,
    ) -> Result<Value> {
        let client = self.build_client(self.retain_timeout_ms)?;
        let url = format!("{}/memories", self.bank_base(bank_id));
        let req = client.post(url).json(&json!({
            "items": items,
            "document_tags": document_tags,
            "async": async_mode,
        }));
        self.send_json(req).await
    }

    pub async fn recall(&self, req: HindsightRecallRequest<'_>) -> Result<Vec<HindsightRecallResultItem>> {
        let client = self.build_client(self.recall_timeout_ms)?;
        let url = format!("{}/memories/recall", self.bank_base(req.bank_id));
        let mut body = json!({
            "query": req.query,
            "types": req.types,
            "max_tokens": req.max_tokens,
            "budget": req.budget.as_str(),
        });
        if !req.tags.is_empty() {
            body["tags"] = json!(req.tags);
            if let Some(tm) = req.tags_match {
                body["tags_match"] = Value::String(tm.to_string());
            }
        }
        let val = self.send_json(client.post(url).json(&body)).await?;
        let mut out = Vec::new();
        if let Some(arr) = val
            .get("results")
            .or_else(|| val.get("memories"))
            .or_else(|| val.get("items"))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                if let Ok(mut parsed) = serde_json::from_value::<HindsightRecallResultItem>(item.clone()) {
                    if let Some(scores) = parsed.scores.take() {
                        parsed.score = scores.final_score;
                    }
                    if !parsed.content.trim().is_empty() {
                        out.push(parsed);
                    }
                }
            }
        }
        Ok(out)
    }

    pub async fn reflect(
        &self,
        bank_id: &str,
        query: &str,
        context: Option<&str>,
        budget: HindsightBudget,
        tags: &[String],
        tags_match: Option<&str>,
    ) -> Result<String> {
        let client = self.build_client(self.reflect_timeout_ms)?;
        let url = format!("{}/reflect", self.bank_base(bank_id));
        let mut body = json!({
            "query": query,
            "budget": budget.as_str(),
        });
        if let Some(ctx) = context.map(str::trim).filter(|s| !s.is_empty()) {
            body["context"] = Value::String(ctx.to_string());
        }
        if !tags.is_empty() {
            body["tags"] = json!(tags);
            if let Some(tm) = tags_match {
                body["tags_match"] = Value::String(tm.to_string());
            }
        }
        let val = self.send_json(client.post(url).json(&body)).await?;
        if let Some(text) = val
            .get("text")
            .or_else(|| val.get("answer"))
            .or_else(|| val.get("content"))
            .and_then(|v| v.as_str())
        {
            return Ok(text.to_string());
        }
        Ok(serde_json::to_string_pretty(&val)?)
    }

    pub async fn list_memories(&self, bank_id: &str, limit: usize) -> Result<Value> {
        let client = self.build_client(self.request_timeout_ms)?;
        let url = format!("{}/memories/list?limit={limit}", self.bank_base(bank_id));
        self.send_json(client.get(url)).await
    }

    pub async fn list_mental_models(&self, bank_id: &str, detail: &str) -> Result<Vec<MentalModelRecord>> {
        let client = self.build_client(self.request_timeout_ms)?;
        let url = format!(
            "{}/mental-models?detail={}&limit=1000&offset=0",
            self.bank_base(bank_id),
            url_encode_segment(detail)
        );
        let val = self.send_json(client.get(url)).await?;
        let mut out = Vec::new();
        if let Some(arr) = val
            .get("items")
            .or_else(|| val.get("mental_models"))
            .or_else(|| val.as_array().map(|_| &val))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                if let Ok(rec) = serde_json::from_value::<MentalModelRecord>(item.clone()) {
                    out.push(rec);
                }
            }
        }
        Ok(out)
    }

    pub async fn get_mental_model(&self, bank_id: &str, id: &str) -> Result<MentalModelRecord> {
        let client = self.build_client(self.request_timeout_ms)?;
        let url = format!("{}/mental-models/{}", self.bank_base(bank_id), url_encode_segment(id));
        let val = self.send_json(client.get(url)).await?;
        Ok(serde_json::from_value(val)?)
    }

    pub async fn create_mental_model(&self, req: CreateMentalModelRequest<'_>) -> Result<Value> {
        let client = self.build_client(self.request_timeout_ms)?;
        let url = format!("{}/mental-models", self.bank_base(req.bank_id));
        let mut body = json!({
            "id": req.id,
            "name": req.name,
            "source_query": req.source_query,
            "tags": req.tags,
            "max_tokens": req.max_tokens,
        });
        if let Some(t) = req.trigger {
            body["trigger"] = serde_json::to_value(t)?;
        }
        self.send_json(client.post(url).json(&body)).await
    }

    pub async fn refresh_mental_model(&self, bank_id: &str, id: &str) -> Result<Value> {
        let client = self.build_client(self.reflect_timeout_ms)?;
        let url = format!(
            "{}/mental-models/{}/refresh",
            self.bank_base(bank_id),
            url_encode_segment(id)
        );
        self.send_json(client.post(url).json(&json!({}))).await
    }

    pub async fn delete_mental_model(&self, bank_id: &str, id: &str) -> Result<Value> {
        let client = self.build_client(self.request_timeout_ms)?;
        let url = format!("{}/mental-models/{}", self.bank_base(bank_id), url_encode_segment(id));
        self.send_json(client.delete(url)).await
    }

    pub async fn get_mental_model_history(&self, bank_id: &str, id: &str) -> Result<Vec<MentalModelHistoryEntry>> {
        let client = self.build_client(self.request_timeout_ms)?;
        let url = format!(
            "{}/mental-models/{}/history",
            self.bank_base(bank_id),
            url_encode_segment(id)
        );
        let val = self.send_json(client.get(url)).await?;
        let mut out = Vec::new();
        if let Some(arr) = val
            .get("history")
            .or_else(|| val.get("items"))
            .or_else(|| val.as_array().map(|_| &val))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                if let Ok(entry) = serde_json::from_value::<MentalModelHistoryEntry>(item.clone()) {
                    out.push(entry);
                }
            }
        }
        Ok(out)
    }
}

fn url_encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
