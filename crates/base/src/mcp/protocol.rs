//! MCP Protocol types (JSON-RPC 2.0)

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC request
#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: &'static str,
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC notification (a request without an `id`).
#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: &'static str,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcNotification {
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC response
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(default, deserialize_with = "answered_id")]
    pub id: Option<u64>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<JsonRpcError>,
}

/// The request an answer is for. A few servers send the number back as text or
/// as `1.0`; their answer is still for that request, which would otherwise wait
/// until it times out.
fn answered_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::String(text)) => Some(text.trim().parse().map_err(serde::de::Error::custom)?),
        Some(id) => id.as_u64().or_else(|| {
            id.as_f64()
                .filter(|id| id.fract() == 0.0 && *id >= 0.0)
                .map(|id| id as u64)
        }),
        None => None,
    })
}

/// JSON-RPC error
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

/// MCP Initialize params
#[derive(Debug, Clone, Serialize)]
pub struct InitializeParams {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    pub capabilities: ClientCapabilities,
    #[serde(rename = "clientInfo")]
    pub client_info: ClientInfo,
}

/// The client capabilities sent in `initialize`.
///
/// A capability is declared only when this client actually answers the requests
/// that come with it: `roots` is present exactly when [`McpRoot`]s were resolved
/// for the connection, and `roots/list` is refused otherwise.
#[derive(Debug, Clone, Serialize, Default)]
pub struct ClientCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<RootsClientCapability>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RootsClientCapability {
    /// The client's root list never changes after `initialize`, so a server is
    /// told it will hear no `notifications/roots/list_changed`.
    #[serde(rename = "listChanged")]
    pub list_changed: bool,
}

impl ClientCapabilities {
    /// Advertise `roots` only when the connection has a root list to serve.
    pub fn for_roots(roots: Option<&[McpRoot]>) -> Self {
        Self {
            roots: roots.map(|_| RootsClientCapability { list_changed: false }),
        }
    }
}

/// One entry of a `roots/list` result: a `file://` URI the server may read.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpRoot {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl McpRoot {
    /// The root for one directory, percent-encoded as a `file://` URI with a
    /// trailing slash. A path that cannot be expressed as a file URL (a relative
    /// one) yields no root rather than a malformed one.
    pub fn directory(dir: &std::path::Path) -> Option<Self> {
        let uri = match url::Url::from_directory_path(dir) {
            Ok(uri) => uri.to_string(),
            Err(()) => return None,
        };
        Some(Self { uri, name: None })
    }
}

/// JSON-RPC "method not found", the answer for every server-initiated method
/// this client does not serve.
pub const METHOD_NOT_FOUND_CODE: i64 = -32601;

fn method_not_found_reply(id: &Value, method: &str) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": METHOD_NOT_FOUND_CODE, "message": format!("Method not found: {method}") },
    })
}

/// The JSON-RPC 2.0 response to one server-initiated request.
///
/// Only two methods are served: `ping`, and `roots/list` when the connection
/// declared `roots`. Everything else (`sampling/createMessage`,
/// `resources/subscribe`, `resources/unsubscribe`, `elicitation/create`, …) is
/// refused by name so the server gets an answer instead of a silent timeout.
/// Both transports answer through this function, so they cannot diverge.
pub fn server_request_reply(method: &str, id: &Value, roots: Option<&[McpRoot]>) -> Value {
    match method {
        "ping" => serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "roots/list" => match roots {
            Some(roots) => serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "roots": roots },
            }),
            None => method_not_found_reply(id, method),
        },
        other => method_not_found_reply(id, other),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// MCP Initialize result
#[derive(Debug, Clone, Deserialize)]
pub struct InitializeResult {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    pub capabilities: ServerCapabilities,
    #[serde(rename = "serverInfo")]
    pub server_info: Option<ServerInfo>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ServerCapabilities {
    #[serde(default)]
    pub tools: Option<ToolsCapability>,
    #[serde(default)]
    pub resources: Option<ResourcesCapability>,
    #[serde(default)]
    pub prompts: Option<PromptsCapability>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ToolsCapability {
    #[serde(rename = "listChanged", default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResourcesCapability {
    #[serde(default)]
    pub subscribe: bool,
    #[serde(rename = "listChanged", default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct PromptsCapability {
    #[serde(rename = "listChanged", default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
}

/// MCP Tool definition from server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default = "no_arguments")]
    pub input_schema: Value,
}

/// The schema of a tool whose server names none.
fn no_arguments() -> Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

/// Read the tools that are well formed. One broken entry must not cost the
/// caller every other tool of the server.
fn well_formed_tools<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<McpToolDef>, D::Error> {
    let entries = Vec::<Value>::deserialize(deserializer)?;
    let mut tools = Vec::with_capacity(entries.len());
    for entry in entries {
        match McpToolDef::deserialize(&entry) {
            Ok(tool) if !tool.name.is_empty() => tools.push(tool),
            Ok(_) => crate::logging::warn("MCP: skipped a tool without a name"),
            Err(error) => crate::logging::warn(&format!("MCP: skipped a malformed tool: {error}")),
        }
    }
    Ok(tools)
}

/// Read a result's blocks. The call has run by then, so a malformed block is
/// named beside the others instead of hiding what the tool did.
fn readable_blocks<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<ContentBlock>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Null => Vec::new(),
        Value::String(text) => vec![ContentBlock::Text { text }],
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| ContentBlock::deserialize(block).unwrap_or(ContentBlock::Unsupported))
            .collect(),
        block => vec![ContentBlock::deserialize(&block).unwrap_or(ContentBlock::Unsupported)],
    })
}

/// One page of a list result. A server may split any of its lists, and names
/// the next page with `nextCursor`.
pub trait ListPage: serde::de::DeserializeOwned {
    type Item;
    /// The entries of this page and the cursor of the next one.
    fn into_parts(self) -> (Vec<Self::Item>, Option<String>);
}

/// tools/list result
#[derive(Debug, Clone, Deserialize)]
pub struct ToolsListResult {
    #[serde(deserialize_with = "well_formed_tools")]
    pub tools: Vec<McpToolDef>,
    #[serde(rename = "nextCursor", default)]
    pub next_cursor: Option<String>,
}

impl ListPage for ToolsListResult {
    type Item = McpToolDef;
    fn into_parts(self) -> (Vec<McpToolDef>, Option<String>) {
        (self.tools, self.next_cursor)
    }
}

/// tools/call params
#[derive(Debug, Clone, Serialize)]
pub struct ToolCallParams {
    pub name: String,
    pub arguments: Value,
}

/// tools/call result
#[derive(Debug, Clone, Deserialize)]
pub struct ToolCallResult {
    #[serde(default, deserialize_with = "readable_blocks")]
    pub content: Vec<ContentBlock>,
    /// The result as JSON, from a tool that declares an `outputSchema`.
    #[serde(rename = "structuredContent", default)]
    pub structured_content: Option<Value>,
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

/// Content block in tool result
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "audio")]
    Audio {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "resource")]
    Resource { resource: ResourceContent },
    #[serde(rename = "resource_link")]
    ResourceLink(ResourceLink),
    /// A block type a later protocol version added. One such block must not
    /// cost the caller the rest of the result.
    #[serde(other)]
    Unsupported,
}

/// A resource a tool result points at instead of embedding it.
#[derive(Debug, Clone, Deserialize)]
pub struct ResourceLink {
    pub uri: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "mimeType", default)]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResourceContent {
    pub uri: String,
    #[serde(rename = "mimeType")]
    pub mime_type: Option<String>,
    pub text: Option<String>,
    pub blob: Option<String>,
}

/// One entry of a `resources/list` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpResourceDef {
    pub uri: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "mimeType", default)]
    pub mime_type: Option<String>,
}

/// resources/list result
#[derive(Debug, Clone, Deserialize)]
pub struct ResourcesListResult {
    #[serde(default)]
    pub resources: Vec<McpResourceDef>,
    #[serde(rename = "nextCursor", default)]
    pub next_cursor: Option<String>,
}

impl ListPage for ResourcesListResult {
    type Item = McpResourceDef;
    fn into_parts(self) -> (Vec<McpResourceDef>, Option<String>) {
        (self.resources, self.next_cursor)
    }
}

/// resources/read params
#[derive(Debug, Clone, Serialize)]
pub struct ReadResourceParams<'a> {
    pub uri: &'a str,
}

/// resources/read result
#[derive(Debug, Clone, Deserialize)]
pub struct ReadResourceResult {
    #[serde(default)]
    pub contents: Vec<ResourceContent>,
}

/// One argument a prompt accepts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptArgument {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
}

/// One entry of a `prompts/list` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPromptDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub arguments: Vec<PromptArgument>,
}

/// prompts/list result
#[derive(Debug, Clone, Deserialize)]
pub struct PromptsListResult {
    #[serde(default)]
    pub prompts: Vec<McpPromptDef>,
    #[serde(rename = "nextCursor", default)]
    pub next_cursor: Option<String>,
}

impl ListPage for PromptsListResult {
    type Item = McpPromptDef;
    fn into_parts(self) -> (Vec<McpPromptDef>, Option<String>) {
        (self.prompts, self.next_cursor)
    }
}

/// prompts/get params
#[derive(Debug, Clone, Serialize)]
pub struct GetPromptParams {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
}

/// One message returned by `prompts/get`.
#[derive(Debug, Clone, Deserialize)]
pub struct PromptMessage {
    pub role: String,
    pub content: ContentBlock,
}

/// prompts/get result
#[derive(Debug, Clone, Deserialize)]
pub struct GetPromptResult {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub messages: Vec<PromptMessage>,
}

/// MCP server configuration
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct McpServerConfig {
    /// Command for stdio servers. Empty for remote (HTTP/SSE) servers, which
    /// are reached at `url` instead.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    /// Whether this server can be shared across sessions (default: true).
    /// Stateless API wrappers (Todoist, Canvas) should be shared.
    /// Stateful servers (Playwright browser) should not be shared.
    #[serde(default = "default_shared")]
    pub shared: bool,
    /// Transport type, Claude Code compatible: "stdio" (default), "http" /
    /// "streamable-http" (MCP Streamable HTTP, falling back to legacy SSE),
    /// or "sse" (legacy HTTP+SSE). An entry with a `url` and no `command` is
    /// treated as "http" even without an explicit type.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Endpoint URL for remote (HTTP/SSE) servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Extra HTTP headers sent with every request to a remote server (for
    /// example a static `Authorization: Bearer ...`). When no `Authorization`
    /// header is configured, horon-agent uses OAuth tokens from `horon-agent mcp login`.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub headers: std::collections::HashMap<String, String>,
    /// Whether this server is enabled (default: true). Disabled servers stay
    /// registered in config but are not spawned or connected at load time
    /// until re-enabled (issue #436). opencode-style `"enabled": false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Claude Code style alias: `"disabled": true`. Wins over `enabled` when
    /// both are present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    /// Per-request reply timeout in seconds for this server (tools/call,
    /// tools/list, initialize). Absent keeps the default of 30s. Servers whose
    /// tools legitimately run long (multi-engine web search, browser fetch, PDF
    /// extraction) can raise it here (issues #802, #1174).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

impl McpServerConfig {
    /// A config entry is stdio when it has a command and is not explicitly a
    /// remote (http/sse) transport.
    pub fn is_stdio(&self) -> bool {
        let transport = self.transport.as_deref().map(str::trim);
        transport.is_none_or(|kind| kind.is_empty() || kind.eq_ignore_ascii_case("stdio"))
            && !self.command.trim().is_empty()
    }

    pub(super) fn explicit_remote_transport(&self) -> Option<RemoteTransport> {
        match self.transport.as_deref()?.trim().to_ascii_lowercase().as_str() {
            "http" | "streamable-http" | "streamable_http" | "streamablehttp" => Some(RemoteTransport::StreamableHttp),
            "sse" => Some(RemoteTransport::LegacySse),
            _ => None,
        }
    }

    /// The remote transport for this entry, or `None` for stdio servers.
    /// An entry with only a `url` (no command, no type) is Streamable HTTP.
    pub fn remote_transport(&self) -> Option<RemoteTransport> {
        if let Some(kind) = self.explicit_remote_transport() {
            return Some(kind);
        }
        // Only infer HTTP when the transport is omitted. Explicit stdio or an
        // unknown type must not silently turn into a remote connection.
        if self.transport.as_deref().is_some_and(|kind| !kind.trim().is_empty()) {
            return None;
        }
        let has_url = self.url.as_deref().is_some_and(|u| !u.trim().is_empty());
        (has_url && self.command.trim().is_empty()).then_some(RemoteTransport::StreamableHttp)
    }

    /// Whether this is a remote (HTTP/SSE) server.
    pub fn is_remote(&self) -> bool {
        self.remote_transport().is_some()
    }

    /// Whether horon-agent can connect to this entry: a stdio command, or a remote
    /// transport with a URL.
    pub fn is_runnable(&self) -> bool {
        if self.is_stdio() {
            return true;
        }
        self.is_remote() && self.url.as_deref().is_some_and(|u| !u.trim().is_empty())
    }

    /// Short human description of where this server runs, safe to log (URL
    /// query strings are dropped because they may carry credentials).
    pub fn display_target(&self) -> String {
        if let Some(kind) = self.remote_transport() {
            let target = self.url.as_deref().and_then(|raw| match url::Url::parse(raw) {
                Ok(url) => Some(url),
                Err(_) => {
                    crate::logging::debug("Cannot display invalid MCP target URL");
                    None
                }
            });
            let target = target.and_then(|mut url| {
                if url.set_username("").is_err() || url.set_password(None).is_err() {
                    // Never display userinfo from an opaque, unsanitizable URL.
                    return None;
                }
                url.set_query(None);
                url.set_fragment(None);
                Some(url.to_string())
            });
            format!("{} {}", kind.label(), target.as_deref().unwrap_or("[invalid URL]"))
        } else {
            format!("{} {:?}", self.command, self.args)
        }
    }

    /// Whether this server should be spawned/connected automatically.
    /// Defaults to true. `"disabled": true` (Claude Code style) wins over
    /// `"enabled"` (opencode style) when both are present. Disabled servers
    /// stay in config and can still be connected on demand by name.
    pub fn is_enabled(&self) -> bool {
        if let Some(disabled) = self.disabled {
            return !disabled;
        }
        self.enabled.unwrap_or(true)
    }
}

/// Remote MCP transport flavors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteTransport {
    /// MCP Streamable HTTP (spec 2025-03-26 and later). Falls back to legacy
    /// SSE when the server rejects the initial POST.
    StreamableHttp,
    /// Legacy HTTP+SSE transport (spec 2024-11-05).
    LegacySse,
}

impl RemoteTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::StreamableHttp => "http",
            Self::LegacySse => "sse",
        }
    }
}

fn default_shared() -> bool {
    true
}

/// Full MCP configuration file
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct McpConfig {
    /// Server map. Accepts the canonical Claude Code key `mcpServers` as well as
    /// horon-agent's historical `servers` key.
    #[serde(default, alias = "mcpServers")]
    pub servers: std::collections::HashMap<String, McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct UnresolvedEnvironmentVariable {
    server: String,
    variable: String,
}

fn valid_environment_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('_' | 'A'..='Z' | 'a'..='z'))
        && chars.all(|ch| matches!(ch, '_' | 'A'..='Z' | 'a'..='z' | '0'..='9'))
}

/// Expand Claude Code's documented `${VAR}` and `${VAR:-default}` syntax in a
/// single config string. Unsupported/malformed expressions are preserved.
fn expand_environment_string<F>(value: &str, lookup: &F, unresolved: &mut std::collections::BTreeSet<String>) -> String
where
    F: Fn(&str) -> Option<String>,
{
    let mut output = String::with_capacity(value.len());
    let mut remainder = value;

    while let Some(start) = remainder.find("${") {
        output.push_str(&remainder[..start]);
        let expression_start = start + 2;
        let Some(relative_end) = remainder[expression_start..].find('}') else {
            output.push_str(&remainder[start..]);
            return output;
        };
        let end = expression_start + relative_end;
        let expression = &remainder[expression_start..end];
        let (variable, default) = match expression.split_once(":-") {
            Some((variable, default)) => (variable, Some(default)),
            None => (expression, None),
        };
        let literal = &remainder[start..=end];

        if !valid_environment_variable_name(variable) {
            output.push_str(literal);
        } else if let Some(expanded) = lookup(variable) {
            output.push_str(&expanded);
        } else if let Some(default) = default {
            output.push_str(default);
        } else {
            unresolved.insert(variable.to_string());
            output.push_str(literal);
        }

        remainder = &remainder[end + 1..];
    }

    output.push_str(remainder);
    output
}

/// Parse a JSON config. Editors on Windows may put a byte order mark first.
pub(super) fn json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes),
    )?)
}

impl McpConfig {
    /// Load config from file
    pub fn load_from_file(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read(path)?;
        horon_agent_perf_counters::record_mcp_config_read(content.len() as u64);
        json(&content)
    }

    /// Save config to a JSON file
    pub fn save_to_file(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    /// Expand environment references only after all config sources have been
    /// merged. This avoids warning about shadowed definitions and ensures every
    /// downstream consumer, including the tool-schema cache, sees the exact
    /// values that will be passed to the MCP process.
    fn expand_environment_variables_with<F>(&mut self, lookup: F) -> Vec<UnresolvedEnvironmentVariable>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut warnings = Vec::new();

        for (server_name, config) in &mut self.servers {
            let mut unresolved = std::collections::BTreeSet::new();
            config.command = expand_environment_string(&config.command, &lookup, &mut unresolved);
            for arg in &mut config.args {
                *arg = expand_environment_string(arg, &lookup, &mut unresolved);
            }
            for value in config.env.values_mut() {
                *value = expand_environment_string(value, &lookup, &mut unresolved);
            }
            if let Some(url) = &mut config.url {
                *url = expand_environment_string(url, &lookup, &mut unresolved);
            }
            for value in config.headers.values_mut() {
                *value = expand_environment_string(value, &lookup, &mut unresolved);
            }

            warnings.extend(unresolved.into_iter().map(|variable| UnresolvedEnvironmentVariable {
                server: server_name.clone(),
                variable,
            }));
        }

        warnings.sort();
        warnings
    }

    fn expand_environment_variables(&mut self) {
        let warnings = self.expand_environment_variables_with(|variable| std::env::var(variable).ok());
        for warning in warnings {
            crate::logging::warn(&format!(
                "MCP: Server '{}' references unset environment variable '{}'; leaving '${{{}}}' unexpanded",
                warning.server, warning.variable, warning.variable
            ));
        }
    }

    /// Parse MCP servers from Codex CLI's config.toml ([mcp_servers.*] sections).
    /// The live Codex source in `mcp::sources` reads through this.
    pub(super) fn load_from_codex_toml(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        horon_agent_perf_counters::record_mcp_config_read(content.len() as u64);
        let table: toml::Table = content.parse()?;

        let mut config = Self::default();
        if let Some(toml::Value::Table(mcp_servers)) = table.get("mcp_servers") {
            for (name, value) in mcp_servers {
                if let toml::Value::Table(server) = value {
                    let command = server.get("command").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if command.is_empty() {
                        continue;
                    }
                    let args = server
                        .get("args")
                        .and_then(|v| v.as_array())
                        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    let env = server
                        .get("env")
                        .and_then(|v| v.as_table())
                        .map(|t| {
                            t.iter()
                                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                                .collect()
                        })
                        .unwrap_or_default();
                    let shared = server.get("shared").and_then(|v| v.as_bool()).unwrap_or(true);
                    // Codex uses `enabled = false` to keep a server registered
                    // but not started; carrying it over keeps a disabled server
                    // disabled instead of silently activating it.
                    let enabled = server.get("enabled").and_then(|v| v.as_bool());
                    config.servers.insert(
                        name.clone(),
                        McpServerConfig {
                            command,
                            args,
                            env,
                            shared,
                            transport: None,
                            url: None,
                            headers: std::collections::HashMap::new(),
                            enabled,
                            disabled: None,
                            timeout_secs: None,
                        },
                    );
                }
            }
        }
        Ok(config)
    }

    /// Parse the project-local config bytes an authorization decision covered,
    /// highest priority first: `.horon/mcp.json`, then `.mcp.json`
    /// (Claude Code project config), then `.claude/mcp.json` (legacy
    /// compatibility). An earlier file keeps a same-named server.
    fn parse_project_locals(root: &std::path::Path, files: &[crate::workspace_trust::ProjectConfigFile]) -> Self {
        let mut merged = Self::default();
        for file in files {
            horon_agent_perf_counters::record_mcp_config_read(file.bytes.len() as u64);
            let read = json::<Self>(&file.bytes);
            let config = super::sources::keep_mcp(&root.join(file.relative), read);
            super::sources::merge_lower(&mut merged.servers, config.servers);
        }
        merged
    }

    /// Whether the workspace's project-local config may be used, and if so the config.
    ///
    /// This is the single enforcement point for workspace trust: the digest, the
    /// recorded decision and the bytes that are then parsed all come from one read.
    pub(super) fn load_authorized_project_locals(project_root: &std::path::Path) -> Self {
        match crate::workspace_trust::authorize_project_config(project_root) {
            crate::workspace_trust::ProjectConfigAccess::Absent => Self::default(),
            crate::workspace_trust::ProjectConfigAccess::Skipped { reason } => {
                crate::logging::warn(&format!(
                    "MCP: project-local config in {} was not loaded: {reason}",
                    project_root.display()
                ));
                Self::default()
            }
            crate::workspace_trust::ProjectConfigAccess::Allowed { snapshot } => {
                Self::parse_project_locals(project_root, &snapshot.files)
            }
        }
    }

    /// Load from default locations (merges horon-agent global + local, local overrides),
    /// resolving project-local config against the process working directory.
    pub fn load() -> Self {
        let cwd = std::env::current_dir().ok();
        Self::load_for_dir(cwd.as_deref())
    }

    /// Load from default locations, resolving project-local config
    /// (`.horon/mcp.json`, `.mcp.json`, `.claude/mcp.json`, and the per-project
    /// entries in `~/.claude.json`) against `project_dir` instead of the
    /// process working directory when provided.
    ///
    /// Remote/client sessions run inside a long-lived server whose cwd is
    /// unrelated to the session's project, so the session working directory
    /// must be threaded through explicitly (issue #420). The sources and their
    /// order are described in `mcp::sources`.
    pub fn load_for_dir(project_dir: Option<&std::path::Path>) -> Self {
        let mut merged = Self {
            servers: super::sources::load_merged(project_dir),
        };
        // Claude Code expands environment references after source precedence is
        // resolved, so remote servers receive already-expanded URLs and headers.
        merged.expand_environment_variables();

        // Drop entries horon-agent cannot run (unknown transport, or a remote entry
        // without a URL) so they don't fail to connect, but log them so the
        // omission is visible.
        merged.servers.retain(|name, cfg| {
            let keep = cfg.is_runnable();
            if !keep {
                crate::logging::info(&format!(
                    "MCP: Skipping server '{}' (type {:?}): needs a `command` or a remote `url`",
                    name, cfg.transport
                ));
            }
            keep
        });

        merged
    }
}
