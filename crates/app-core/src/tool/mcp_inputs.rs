//! Strictly-typed input structs for `mcp_search`, `mcp_call`, and `mcp`.

use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct McpSearchInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    #[serde(default)]
    pub(super) server: Option<String>,
    #[serde(default)]
    pub(super) query: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct McpCallInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    pub(super) server: String,
    pub(super) tool: String,
    #[serde(default)]
    pub(super) arguments: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct McpToolInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    pub(super) action: String,
    #[serde(default)]
    pub(super) server: Option<String>,
    #[serde(default)]
    pub(super) command: Option<String>,
    #[serde(default, deserialize_with = "crate::tool::serde_coerce::optional_string_array")]
    pub(super) args: Option<Vec<String>>,
    #[serde(default)]
    pub(super) env: Option<HashMap<String, String>>,
    #[serde(default)]
    pub(super) url: Option<String>,
    #[serde(default)]
    pub(super) headers: Option<HashMap<String, String>>,
    #[serde(default)]
    pub(super) transport: Option<String>,
    /// Resource URI for `read_resource`.
    #[serde(default)]
    pub(super) uri: Option<String>,
    /// Prompt name for `get_prompt`.
    #[serde(default)]
    pub(super) name: Option<String>,
    /// Prompt arguments for `get_prompt`; the server expands them.
    #[serde(default)]
    pub(super) arguments: Option<Value>,
}
