//! MCP management tool - stdio/remote connections and noninteractive OAuth management

#[cfg(test)]
#[path = "mcp_remote_management_tests.rs"]
mod remote_management_tests;

use crate::mcp::{McpManager, McpServerConfig, dispatch_name};
use crate::tool::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::RwLock;

#[path = "mcp_inputs.rs"]
mod inputs;
#[path = "mcp_resources.rs"]
mod resources;

use inputs::{McpCallInput, McpSearchInput, McpToolInput};
use resources::{bash_allowed_in_session, ensure_mcp_server_allowed, mcp_server_allowed_in_session};

#[derive(Debug, Serialize)]
struct McpSearchResult {
    name: String,
    server: String,
    tool: String,
    description: String,
    input_schema: Value,
}

/// Upper bound on definitions one `mcp_search` call loads into context via
/// tool references, so an empty or broad query cannot pull in a whole catalog.
const MAX_SEARCH_TOOL_REFERENCES: usize = 32;
/// Tools a connect, reload or list result names per server; the rest are
/// counted and reached through `mcp_search`. A gateway with hundreds of tools
/// would otherwise put every name, and on connect every schema, into context.
const LISTED_TOOLS: usize = 20;

/// `names` joined with `separator`, at most [`LISTED_TOOLS`] of them, and the
/// count of the rest.
fn listed_names<S: AsRef<str>>(names: &[S], separator: &str) -> String {
    let mut out = names
        .iter()
        .take(LISTED_TOOLS)
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(separator);
    let rest = names.len().saturating_sub(LISTED_TOOLS);
    if rest > 0 {
        out.push_str(&format!(
            "{separator}... and {rest} more (mcp_search finds one by name or purpose)"
        ));
    }
    out
}

/// Token budget for one `mcp_search` result. Descriptions and schemas are
/// fitted to it adaptively: a narrow query keeps everything, a broad one
/// trims long descriptions first, then drops schemas for lower matches.
const SEARCH_TOKEN_BUDGET: usize = 6_000;

/// Shortest a description is clipped to when fitting the search budget.
const MIN_SEARCH_DESCRIPTION_CHARS: usize = 120;

/// Clip `text` to `max` chars on a char boundary, marking the cut.
fn clip_description(text: &str, max: usize) -> std::borrow::Cow<'_, str> {
    let text = text.trim();
    match text.char_indices().nth(max) {
        None => std::borrow::Cow::Borrowed(text),
        Some((idx, _)) => std::borrow::Cow::Owned(format!("{}…", &text[..idx])),
    }
}

fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    let needle = needle_lower.as_bytes();
    needle.is_empty()
        || haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// How well a tool matches a search query. Name matches outrank description
/// matches, so a query like "calendar" does not return every tool whose
/// documentation merely mentions a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MatchRank {
    Description,
    Name,
}

fn match_rank(query_terms: &[String], name: &str, server: &str, tool: &str, description: &str) -> Option<MatchRank> {
    let in_names = |term: &str| {
        contains_ascii_icase(name, term) || contains_ascii_icase(server, term) || contains_ascii_icase(tool, term)
    };
    if query_terms.iter().all(|term| in_names(term)) {
        return Some(MatchRank::Name);
    }
    query_terms
        .iter()
        .all(|term| in_names(term) || contains_ascii_icase(description, term))
        .then_some(MatchRank::Description)
}

#[derive(Serialize)]
struct SearchResultView<'a> {
    name: &'a str,
    server: &'a str,
    tool: &'a str,
    description: std::borrow::Cow<'a, str>,
    input_schema: &'a Value,
}

/// Render search matches within `budget` tokens. Tries the loosest settings
/// first: every match in full, then shorter descriptions, then full detail for
/// only the leading matches with the rest listed by name. The first rendering
/// that fits wins, so small results are never trimmed.
fn fit_search_results(matches: &[McpSearchResult], budget: usize) -> Result<(String, usize)> {
    use horon_agent_core::util::estimate_tokens;
    let render = |detailed: usize, description_chars: Option<usize>| -> Result<String> {
        let mut out = match description_chars {
            None => serde_json::to_string(&matches[..detailed])?,
            Some(max) => {
                let head: Vec<SearchResultView<'_>> = matches[..detailed]
                    .iter()
                    .map(|m| SearchResultView {
                        name: &m.name,
                        server: &m.server,
                        tool: &m.tool,
                        description: clip_description(&m.description, max),
                        input_schema: &m.input_schema,
                    })
                    .collect();
                serde_json::to_string(&head)?
            }
        };
        if detailed < matches.len() {
            let rest: Vec<&str> = matches[detailed..].iter().map(|m| m.name.as_str()).collect();
            out.push_str(&format!(
                "\n\n{} more matches (names only; search for one by name for its schema): {}",
                rest.len(),
                rest.join(", ")
            ));
        }
        Ok(out)
    };
    let fits = |out: &String| estimate_tokens(out) <= budget;

    let full = render(matches.len(), None)?;
    if fits(&full) {
        return Ok((full, matches.len()));
    }
    // Shorten descriptions progressively, keeping every schema.
    let longest = matches.iter().map(|m| m.description.chars().count()).max().unwrap_or(0);
    let mut chars = longest / 2;
    while chars >= MIN_SEARCH_DESCRIPTION_CHARS {
        let out = render(matches.len(), Some(chars))?;
        if fits(&out) {
            return Ok((out, matches.len()));
        }
        chars /= 2;
    }
    // Keep full detail for as many leading matches as fit.
    let (mut lo, mut hi) = (0usize, matches.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&render(mid, Some(MIN_SEARCH_DESCRIPTION_CHARS))?) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Ok((render(lo, Some(MIN_SEARCH_DESCRIPTION_CHARS))?, lo))
}

/// Fixed MCP discovery surface used when individual server definitions are deferred.
pub struct McpSearchTool {
    manager: Arc<RwLock<McpManager>>,
    registry: Option<super::WeakRegistry>,
}

impl McpSearchTool {
    pub fn new(manager: Arc<RwLock<McpManager>>) -> Self {
        Self {
            manager,
            registry: None,
        }
    }

    pub fn with_registry(mut self, registry: &crate::tool::Registry) -> Self {
        self.registry = Some(registry.downgrade());
        self
    }
}

#[async_trait]
impl Tool for McpSearchTool {
    fn name(&self) -> &str {
        "mcp_search"
    }

    fn description(&self) -> &str {
        "Search available MCP tools by server, name, or description. Returns callable names and input schemas."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "server": {
                    "type": "string",
                    "description": "Optional exact MCP server name."
                },
                "query": {
                    "type": "string",
                    "description": "Optional case-insensitive name or description search."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let accept_large = super::accepts_large_output(&input);
        let params: McpSearchInput = serde_json::from_value(input)?;
        let server_filter = params.server.as_deref().map(str::trim).filter(|s| !s.is_empty());
        // Tokenize the optional query directly, avoiding a lowercased copy of
        // the entire query and an artificial empty-query sentinel.
        let query_terms: Vec<String> = params
            .query
            .iter()
            .flat_map(|query| query.split_whitespace().map(str::to_ascii_lowercase))
            .collect();
        let catalog = self.manager.read().await.searchable_tools().await;
        // An ACP turn also sees its editor's servers, which shadow configured
        // servers of the same name (`session_mcp`).
        let live_registry = self.registry.as_ref().and_then(|r| r.upgrade());
        let overlay = live_registry.as_ref().and_then(|r| r.session_mcp());

        let names = crate::mcp::dispatch_names(&catalog);
        let mut entries: Vec<(String, crate::mcp::McpToolDef, String)> = catalog
            .into_iter()
            .zip(names)
            .map(|((server, tool), name)| (server, tool, name))
            .filter(|(server, _, _)| overlay.as_ref().is_none_or(|overlay| !overlay.serves(server)))
            .collect();
        if let Some(overlay) = &overlay {
            entries.extend(overlay.entries());
        }
        let ranked: Vec<(MatchRank, McpSearchResult)> = entries
            .into_iter()
            .filter_map(|(server, tool, name)| {
                if server_filter.is_some_and(|wanted| wanted != server) {
                    return None;
                }
                let legacy_name = dispatch_name(&server, &tool.name);
                let allowed = live_registry.as_ref().map_or_else(
                    || super::session_mcp_alias_is_allowed(&ctx.session_id, &name, &legacy_name, "mcp_search"),
                    |r| r.mcp_dispatch_is_allowed(&ctx.session_id, &server, &tool.name, &name, "mcp_search"),
                );
                if !allowed {
                    return None;
                }
                let description = tool.description.as_deref().unwrap_or_default();
                let rank = match_rank(&query_terms, &name, &server, &tool.name, description)?;
                Some((
                    rank,
                    McpSearchResult {
                        name,
                        server,
                        tool: tool.name,
                        description: tool
                            .description
                            .unwrap_or_else(|| "MCP tool".to_string())
                            .trim()
                            .to_string(),
                        input_schema: tool.input_schema,
                    },
                ))
            })
            .collect();

        // Name matches win. Description-only matches are noise once any tool
        // matches by name, so they are dropped rather than ranked below.
        let best = ranked.iter().map(|(rank, _)| *rank).max();
        let matches: Vec<McpSearchResult> = ranked
            .into_iter()
            .filter(|(rank, _)| Some(*rank) == best)
            .map(|(_, result)| result)
            .collect();
        let total = matches.len();
        let budget = if accept_large { usize::MAX } else { SEARCH_TOKEN_BUDGET };
        let (output, detailed) = fit_search_results(&matches, budget)?;

        // Ask the agent to load the matched definitions natively. With
        // provider-native deferred loading these become directly callable
        // tools without changing the cached prompt prefix; other providers
        // ignore the references and use `mcp_call` with the schemas above.
        let references: Vec<&str> = matches[..detailed]
            .iter()
            .take(MAX_SEARCH_TOOL_REFERENCES)
            .map(|m| m.name.as_str())
            .collect();
        Ok(ToolOutput::new(output)
            .with_title(format!("MCP tools ({})", total))
            .with_metadata(json!({ "tool_references": references })))
    }
}

/// Fixed MCP execution surface used when individual server definitions are deferred.
pub struct McpCallTool {
    manager: Arc<RwLock<McpManager>>,
    registry: Option<super::WeakRegistry>,
}

impl McpCallTool {
    pub fn new(manager: Arc<RwLock<McpManager>>) -> Self {
        Self {
            manager,
            registry: None,
        }
    }

    pub fn with_registry(mut self, registry: &crate::tool::Registry) -> Self {
        self.registry = Some(registry.downgrade());
        self
    }
}

#[async_trait]
impl Tool for McpCallTool {
    fn name(&self) -> &str {
        "mcp_call"
    }

    fn description(&self) -> &str {
        "Call an MCP server tool discovered with mcp_search."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "server": {"type": "string", "description": "MCP server name."},
                "tool": {"type": "string", "description": "Raw MCP tool name."},
                "arguments": {
                    "type": "object",
                    "additionalProperties": true,
                    "description": "Arguments matching the input schema returned by mcp_search."
                }
            },
            "required": ["server", "tool", "arguments"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let top_accept_large = super::accepts_large_output(&input);
        let mut params: McpCallInput = serde_json::from_value(input)?;
        let dispatched_name = dispatch_name(&params.server, &params.tool);
        // Check the current alias too: a per-alias deny must not be bypassed
        // by spelling the original server/tool pair through mcp_call.
        let catalog = self.manager.read().await.searchable_tools().await;
        // In an ACP turn an editor server shadows a configured server of the
        // same name: its calls go to the editor's proxy, never to the
        // configured process (`session_mcp`).
        let live_registry = self.registry.as_ref().and_then(|r| r.upgrade());
        let editor = match live_registry.as_ref().and_then(|r| r.session_mcp()) {
            Some(overlay) if overlay.serves(&params.server) => Some(
                overlay
                    .find(&params.server, &params.tool)
                    .ok_or_else(|| anyhow::anyhow!("MCP server '{}' has no tool '{}'", params.server, params.tool))?,
            ),
            _ => None,
        };
        let names = crate::mcp::dispatch_names(&catalog);
        let alias = match &editor {
            Some((alias, _)) => alias.as_str(),
            None => catalog
                .iter()
                .zip(&names)
                .find(|((server, tool), _)| server == &params.server && tool.name == params.tool)
                .map(|(_, alias)| alias.as_str())
                .unwrap_or(&dispatched_name),
        };
        let allowed = live_registry.as_ref().map_or_else(
            || super::session_mcp_alias_is_allowed(&ctx.session_id, alias, &dispatched_name, "mcp_call"),
            |r| r.mcp_dispatch_is_allowed(&ctx.session_id, &params.server, &params.tool, alias, "mcp_call"),
        );
        if !allowed {
            anyhow::bail!("MCP tool '{}' is not allowed", alias);
        }
        if params.arguments.is_null() {
            params.arguments = Value::Object(serde_json::Map::new());
        }
        // The escape hatch may arrive at either level; never forward it.
        let accept_large_output = top_accept_large | crate::mcp::take_accept_large_output(&mut params.arguments);

        // Deferred dispatch must honor the same session-local replacement as
        // eager and batched dispatch. Never fall through to the real MCP server
        // when the SDK owner has replaced this identity.
        let custom_name = if super::sdk::custom(&ctx.session_id, alias) {
            Some(alias)
        } else if super::sdk::custom(&ctx.session_id, &dispatched_name) {
            Some(dispatched_name.as_str())
        } else {
            None
        };
        if let Some(custom_name) = custom_name {
            let registry = live_registry.ok_or_else(|| anyhow::anyhow!("SDK MCP override requires a live registry"))?;
            return registry.execute(custom_name, params.arguments, ctx).await;
        }

        if let Some((_, proxy)) = editor {
            let mut arguments = params.arguments;
            if accept_large_output && let Some(object) = arguments.as_object_mut() {
                object.insert(
                    horon_agent_tool_core::ACCEPT_LARGE_OUTPUT_KEY.to_string(),
                    Value::Bool(true),
                );
            }
            return proxy.execute(arguments, ctx).await;
        }

        let handle = {
            let manager = self.manager.read().await;
            manager.resolve_tool_handle(&params.server, &params.tool).await?
        };
        let result = handle.call_tool(&params.tool, params.arguments).await?;

        let title = format!("mcp:{}:{}", params.server, params.tool);
        Ok(crate::mcp::tool_output(result, title, accept_large_output))
    }
}

fn connection_config(params: &McpToolInput, configured: Option<McpServerConfig>) -> Result<McpServerConfig> {
    if params.command.is_some() && params.url.is_some() {
        anyhow::bail!("Supply either 'command' for stdio or 'url' for remote MCP, not both");
    }
    if params.command.is_none() && params.url.is_none() {
        if params.args.is_some() || params.env.is_some() || params.headers.is_some() || params.transport.is_some() {
            anyhow::bail!(
                "Connection overrides require an explicit 'command' or 'url'; omit them to use the configured server"
            );
        }
        return configured.ok_or_else(|| {
            anyhow::anyhow!("'command' or 'url' is required for connect action (server is not in the MCP config)")
        });
    }
    if let Some(url) = params.url.as_deref() {
        if params.args.is_some() || params.env.is_some() {
            anyhow::bail!("'args' and 'env' are only supported for stdio MCP servers");
        }
        let transport = params.transport.as_deref().unwrap_or("http");
        if !matches!(transport, "http" | "streamable-http" | "sse") {
            anyhow::bail!("Remote 'transport' must be 'http', 'streamable-http', or 'sse'");
        }
        validate_remote_url(url)?;
    } else {
        if params
            .command
            .as_deref()
            .is_none_or(|command| command.trim().is_empty())
        {
            anyhow::bail!("'command' must not be empty");
        }
        if params.headers.is_some()
            || params
                .transport
                .as_deref()
                .is_some_and(|transport| transport != "stdio")
        {
            anyhow::bail!("'headers' and remote transports require 'url'");
        }
    }
    Ok(McpServerConfig {
        command: params.command.clone().unwrap_or_default(),
        args: params.args.clone().unwrap_or_default(),
        env: params.env.clone().unwrap_or_default(),
        shared: true,
        transport: params.transport.clone(),
        url: params.url.clone(),
        headers: params.headers.clone().unwrap_or_default(),
        enabled: None,
        disabled: None,
        timeout_secs: None,
    })
}

fn validate_remote_url(value: &str) -> Result<()> {
    let url = url::Url::parse(value).map_err(|_| anyhow::anyhow!("Invalid remote MCP URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        anyhow::bail!("Remote MCP URL must be HTTP(S), without embedded user credentials or a fragment");
    }
    Ok(())
}

pub struct McpManagementTool {
    manager: Arc<RwLock<McpManager>>,
    registry: Option<crate::tool::WeakRegistry>,
}

impl McpManagementTool {
    pub fn new(manager: Arc<RwLock<McpManager>>) -> Self {
        Self {
            manager,
            registry: None,
        }
    }

    pub fn with_registry(mut self, registry: &crate::tool::Registry) -> Self {
        self.registry = Some(registry.downgrade());
        self
    }
}

#[async_trait]
impl Tool for McpManagementTool {
    fn name(&self) -> &str {
        "mcp"
    }

    fn description(&self) -> &str {
        "Manage MCP servers: connections, OAuth, resources, prompts. Covers Model Context Protocol servers over HTTP/SSE and local OAuth status/logout; lists servers' resources and prompts, reads one resource, and expands one prompt. Interactive login requires the explicit CLI command `horon-agent mcp login <configured-server>`."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": [
                        "list",
                        "connect",
                        "disconnect",
                        "reload",
                        "status",
                        "logout",
                        "resources",
                        "read_resource",
                        "prompts",
                        "get_prompt"
                    ],
                    "description": "Action. resources/prompts list; read_resource fetches one resource body; get_prompt expands one prompt on the server."
                },
                "server": {
                    "type": "string",
                    "description": "Server name. Omit for resources/prompts to cover every connected server."
                },
                "command": {
                    "type": "string",
                    "description": "Stdio server command. Mutually exclusive with url."
                },
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Command args."
                },
                "env": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Server env."
                },
                "url": {
                    "type": "string",
                    "description": "HTTP(S) MCP endpoint for an ad hoc remote connect, or OAuth status/logout. Omit command/url to connect a configured server by name."
                },
                "headers": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "HTTP headers for an ad hoc remote connect. A static Authorization header overrides stored OAuth credentials."
                },
                "transport": {
                    "type": "string",
                    "enum": ["stdio", "http", "streamable-http", "sse"],
                    "description": "Ad hoc transport. Remote URLs default to Streamable HTTP with legacy SSE fallback."
                },
                "uri": {
                    "type": "string",
                    "description": "Resource URI for action=read_resource."
                },
                "name": {
                    "type": "string",
                    "description": "Prompt name for action=get_prompt."
                },
                "arguments": {
                    "type": "object",
                    "additionalProperties": true,
                    "description": "Prompt arguments for action=get_prompt."
                }
            },
            "required": ["action"]
        })
    }

    /// `connect` and `reload` start stdio servers or reach remote ones, whether
    /// the call names the command or a configured server.
    fn effects_for_input(&self, input: &Value) -> super::ToolEffects {
        use super::ToolEffects;
        match input.get("action").and_then(Value::as_str) {
            Some("connect" | "reload") => self
                .effects()
                .union(ToolEffects::process())
                .union(ToolEffects::network()),
            _ => self.effects(),
        }
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let accept_large_output = super::accepts_large_output(&input);
        let params: McpToolInput = serde_json::from_value(input)?;
        let started = std::time::Instant::now();
        let action = params.action.clone();
        let server = params.server.clone().unwrap_or_else(|| "none".to_string());
        crate::logging::event_info(
            "MCP_LIFECYCLE",
            vec![
                ("phase", "management_start".to_string()),
                ("action", action.clone()),
                ("server", server.clone()),
                ("session_id", ctx.session_id.clone()),
                ("tool_call_id", ctx.tool_call_id.clone()),
            ],
        );

        let result = match params.action.as_str() {
            "list" => self.list_servers(&ctx.session_id).await,
            "connect" => self.connect_server(params, &ctx.session_id).await,
            "disconnect" => self.disconnect_server(params, &ctx.session_id).await,
            "reload" => self.reload_config(&ctx.session_id).await,
            "status" | "logout" => self.oauth_action(params, &ctx.session_id).await,
            "resources" => self.resources_action(params, &ctx.session_id).await,
            "read_resource" => self.read_resource_action(params, accept_large_output, &ctx.session_id).await,
            "prompts" => self.prompts_action(params, &ctx.session_id).await,
            "get_prompt" => self.get_prompt_action(params, accept_large_output, &ctx.session_id).await,
            "login" => anyhow::bail!(
                "Interactive MCP OAuth login is CLI-only. Run `horon-agent mcp login <configured-server>` in a terminal (add --no-browser to print the authorization URL). No browser was opened."
            ),
            _ => Ok(ToolOutput::new(format!(
                "Unknown action: {}. Use 'list', 'connect', 'disconnect', 'reload', 'status', 'logout', 'resources', 'read_resource', 'prompts', or 'get_prompt'.",
                params.action
            ))
            .with_verdict(horon_agent_tool_types::ToolVerdict::Failed)),
        };

        match &result {
            Ok(output) if output.verdict == Some(horon_agent_tool_types::ToolVerdict::Failed) => {
                crate::logging::event_warn(
                    "MCP_LIFECYCLE",
                    vec![
                        ("phase", "management_done".to_string()),
                        ("action", action),
                        ("server", server),
                        ("session_id", ctx.session_id),
                        ("tool_call_id", ctx.tool_call_id),
                        ("status", "error".to_string()),
                        ("elapsed_ms", started.elapsed().as_millis().to_string()),
                    ],
                )
            }
            Ok(_) => crate::logging::event_info(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "management_done".to_string()),
                    ("action", action),
                    ("server", server),
                    ("session_id", ctx.session_id),
                    ("tool_call_id", ctx.tool_call_id),
                    ("status", "ok".to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            ),
            Err(error) => crate::logging::event_warn(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "management_done".to_string()),
                    ("action", action),
                    ("server", server),
                    ("session_id", ctx.session_id),
                    ("tool_call_id", ctx.tool_call_id),
                    ("status", "error".to_string()),
                    ("error", error.to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            ),
        }

        result
    }
}

// Helper for tests to update cached server names
impl McpManagementTool {
    pub fn manager(&self) -> &Arc<RwLock<McpManager>> {
        &self.manager
    }
}

impl McpManagementTool {
    async fn oauth_action(&self, params: McpToolInput, session_id: &str) -> Result<ToolOutput> {
        if let Some(server) = params.server.as_deref() {
            ensure_mcp_server_allowed(session_id, server)?;
        }
        let configured = if let Some(name) = params.server.as_deref().filter(|_| params.url.is_none()) {
            self.manager.read().await.config().servers.get(name).cloned()
        } else {
            None
        };
        if params.url.is_none() && configured.as_ref().is_some_and(|server| !server.is_remote()) {
            anyhow::bail!("OAuth status/logout is only supported for remote MCP servers");
        }
        let url = params
            .url
            .as_deref()
            .or_else(|| configured.as_ref().and_then(|server| server.url.as_deref()))
            .ok_or_else(|| {
                anyhow::anyhow!("Supply a configured remote 'server' or its 'url' for OAuth status/logout")
            })?;
        validate_remote_url(url)?;
        if params.action == "logout" {
            let removed = crate::mcp::oauth::logout(url)?;
            return Ok(ToolOutput::new(format!("{}. Static headers and existing connections are unchanged. This only forgets local OAuth credentials, not server-side authorization. Disconnect/reconnect active servers to stop using the old token.",
                if removed { "Removed local OAuth credentials" } else { "No local OAuth credentials stored" }))
                .with_title("MCP: OAuth logout"));
        }
        let static_auth = params
            .headers
            .as_ref()
            .or_else(|| configured.as_ref().map(|server| &server.headers))
            .is_some_and(|headers| headers.keys().any(|name| name.eq_ignore_ascii_case("authorization")));
        let status = if static_auth {
            "Static Authorization header configured (takes precedence over OAuth)"
        } else if crate::mcp::oauth::status(url)?.logged_in {
            "OAuth credentials stored (not a connection or token-validity check)"
        } else {
            "No OAuth credentials stored. To sign in, run `horon-agent mcp login <configured-server>` in a terminal."
        };
        Ok(ToolOutput::new(status).with_title("MCP: OAuth status"))
    }

    async fn list_servers(&self, session_id: &str) -> Result<ToolOutput> {
        if crate::hosting::current().is_ok_and(crate::hosting::HostingPolicy::is_shared_worker) {
            crate::mcp::hosted::check_current(&crate::mcp::hosted::HostedRequest {
                operation: crate::mcp::hosted::HostedOperation::Remote,
                server: None,
                package: None,
            })?;
        }
        let manager = self.manager.read().await;
        let servers: Vec<String> = manager
            .connected_servers()
            .await
            .into_iter()
            .filter(|name| mcp_server_allowed_in_session(session_id, name))
            .collect();
        let all_tools = manager.all_tools().await;
        // Configured-but-not-connected servers, including disabled ones
        // (issue #436), so the full config state is visible.
        let mut configured: Vec<(String, bool)> = manager
            .config()
            .servers
            .iter()
            .filter(|(name, _)| !servers.contains(name) && mcp_server_allowed_in_session(session_id, name))
            .map(|(name, cfg)| (name.clone(), cfg.is_enabled()))
            .collect();
        configured.sort();

        if servers.is_empty() && configured.is_empty() {
            let file = crate::storage::home_file("mcp.json");
            return Ok(ToolOutput::new(format!(
                "No MCP servers connected.\n\n\
                To connect a server, use:\n\
                {{\"action\": \"connect\", \"server\": \"name\", \"command\": \"/path/to/server\", \"args\": []}}\n\n\
                Or add servers to {file} or .horon/mcp.json and use {{\"action\": \"reload\"}}.\n\
                .claude/mcp.json is also supported for compatibility.",
            ))
            .with_title("MCP: No servers"));
        }

        // Names only: full descriptions for every tool of every server cost
        // tens of thousands of tokens. `mcp_search` returns descriptions and
        // schemas for the tools the agent actually needs.
        let mut output = String::new();
        output.push_str(&format!(
            "Connected MCP servers: {} ({} tools)\n\n",
            servers.len(),
            all_tools.iter().filter(|(owner, _)| servers.contains(owner)).count()
        ));

        let names = crate::mcp::dispatch_names(&all_tools);
        let registry = self.registry.as_ref().and_then(|r| r.upgrade());
        for server in &servers {
            // Callable aliases, which differ from raw names when servers collide.
            let server_tools: Vec<String> = all_tools
                .iter()
                .zip(&names)
                .filter(|((owner, _), _)| owner == server)
                .map(|((_, tool), fallback)| {
                    registry
                        .as_ref()
                        .and_then(|r| r.mcp_alias(server, &tool.name))
                        .unwrap_or_else(|| fallback.clone())
                })
                .collect();
            output.push_str(&format!(
                "## {} ({} tool{})\n",
                server,
                server_tools.len(),
                if server_tools.len() == 1 { "" } else { "s" }
            ));
            if server_tools.is_empty() {
                output.push_str("(no tools)\n");
            } else {
                output.push_str(&listed_names(&server_tools, ", "));
                output.push('\n');
            }
            output.push('\n');
        }
        if !servers.is_empty() {
            if super::session_lists_mcp_surface(session_id) {
                // The session lists the fixed surface behind `toolbox`, so a
                // direct `mcp_search` is not in its tool list.
                output.push_str(
                    "Use toolbox (action \"run\", tool \"mcp_search\") with a server or query for descriptions and input schemas.\n\n",
                );
            } else {
                output.push_str("Use mcp_search with a server or query for descriptions and input schemas.\n\n");
            }
        }

        if !configured.is_empty() {
            output.push_str("Configured but not connected:\n");
            for (name, enabled) in &configured {
                if *enabled {
                    output.push_str(&format!(
                        "  - {} (enabled; connect with {{\"action\": \"connect\", \"server\": \"{}\"}})\n",
                        name, name
                    ));
                } else {
                    output.push_str(&format!(
                        "  - {} (disabled in config; connect on demand with {{\"action\": \"connect\", \"server\": \"{}\"}})\n",
                        name, name
                    ));
                }
            }
        }

        Ok(ToolOutput::new(output).with_title("MCP: Server list"))
    }

    async fn connect_server(&self, params: McpToolInput, session_id: &str) -> Result<ToolOutput> {
        let server_name = params
            .server
            .clone()
            .ok_or_else(|| anyhow::anyhow!("'server' is required for connect action"))?;
        ensure_mcp_server_allowed(session_id, &server_name)?;

        // Explicit command/URL is ad hoc. Otherwise use the named config,
        // including disabled entries, without changing persistent configuration.
        let configured = self.manager.read().await.config().servers.get(&server_name).cloned();
        let config = connection_config(&params, configured)?;
        if params.command.is_some() && crate::sandbox::enabled() {
            anyhow::bail!(
                "`[sandbox]` is on: a server named by its command would run outside it. A person can add the server to the MCP configuration; then connect it by name"
            );
        }
        if params.command.is_some() && !bash_allowed_in_session(session_id) {
            anyhow::bail!(
                "Ad-hoc stdio MCP server commands are disabled when `bash` is not allowed in this session's tool policy"
            );
        }

        let manager = self.manager.read().await;

        // Check if already connected
        let connected = manager.connected_servers().await;
        if connected.contains(&server_name) {
            return Ok(ToolOutput::new(format!(
                "Server '{}' is already connected. Use 'disconnect' first to reconnect.",
                server_name
            ))
            .with_title("MCP: Already connected"));
        }
        drop(manager);

        // Connect
        let manager = self.manager.read().await;
        match manager.connect(&server_name, &config).await {
            Ok(()) => {
                let tools = manager.all_tools().await;
                let connected = manager.connected_servers().await;
                drop(manager);
                let registry = self.registry.as_ref().and_then(|r| r.upgrade());
                if let Some(registry) = &registry {
                    registry
                        .refresh_mcp_tools(
                            crate::mcp::create_mcp_tools_from_cached_many(&tools, Arc::clone(&self.manager)),
                            &connected,
                        )
                        .await;
                    registry.record_mcp_connection(&server_name, super::McpConnection::Connected);
                }
                let names = crate::mcp::dispatch_names(&tools);
                let server_tools: Vec<_> = tools
                    .iter()
                    .zip(&names)
                    .filter(|((server, _), _)| server == &server_name)
                    .collect();
                let mut output = format!(
                    "Connected to MCP server '{}'\n\nAvailable tools ({}):\n",
                    server_name,
                    server_tools.len()
                );
                let mut references = Vec::new();
                let total = server_tools.len();
                for ((_, tool), fallback) in server_tools.into_iter().take(LISTED_TOOLS) {
                    let name = registry
                        .as_ref()
                        .and_then(|r| r.mcp_alias(&server_name, &tool.name))
                        .unwrap_or_else(|| fallback.clone());
                    // The schema is part of the result on purpose: on providers
                    // without native deferred loading the cached tool list never
                    // changes, so this transcript entry is the only place the
                    // model learns how to call the new tool (via `mcp_call`).
                    // Past the first few, `mcp_search` returns the same schema
                    // for the one tool the model needs.
                    output.push_str(&format!(
                        "  - {}: {}\n    tool: {}  input_schema: {}\n",
                        name,
                        tool.description.as_deref().unwrap_or("(no description)"),
                        tool.name,
                        serde_json::to_string(&tool.input_schema).unwrap_or_else(|_| "{}".to_string()),
                    ));
                    references.push(name);
                }
                if total > LISTED_TOOLS {
                    output.push_str(&format!(
                        "  ... and {} more; mcp_search finds one by name or purpose and returns its schema\n",
                        total - LISTED_TOOLS
                    ));
                }
                references.truncate(MAX_SEARCH_TOOL_REFERENCES);
                if super::session_lists_mcp_surface(session_id) {
                    // The session lists the fixed surface behind `toolbox`, so a
                    // direct `mcp_call` is not in its tool list.
                    output.push_str(&format!(
                        "\nCall these tools through toolbox (action \"run\", tool \"mcp_call\", args with \
                         server=\"{}\", tool=<tool>, and arguments matching input_schema); their schemas \
                         are not in your tool list.\n",
                        server_name
                    ));
                } else {
                    output.push_str(&format!(
                        "\nCall these tools directly by name if they appear in your tool list; \
                         otherwise use mcp_call with server=\"{}\", tool=<tool>, and arguments \
                         matching input_schema.\n",
                        server_name
                    ));
                }

                // The new server's tools load as provider-native deferred
                // definitions (no prompt-cache miss) where supported.
                Ok(ToolOutput::new(output)
                    .with_title(format!("MCP: Connected {}", server_name))
                    .with_metadata(json!({ "tool_references": references })))
            }
            Err(e) => {
                drop(manager);
                if let Some(registry) = self.registry.as_ref().and_then(|r| r.upgrade()) {
                    registry.record_mcp_connection(&server_name, super::McpConnection::Failed(format!("{e:#}")));
                }
                let auth_hint = if config.is_remote()
                    && !config
                        .headers
                        .keys()
                        .any(|key| key.eq_ignore_ascii_case("authorization"))
                {
                    format!(
                        "\nIf authentication is required, configure this server and run `horon-agent mcp login {server_name}` in a terminal, then reconnect. Login never runs automatically."
                    )
                } else {
                    String::new()
                };
                crate::logging::event_warn(
                    "MCP_LIFECYCLE",
                    vec![
                        ("phase", "connect_failed".to_string()),
                        ("server", server_name.clone()),
                        ("session_id", session_id.to_string()),
                        ("error", e.to_string()),
                    ],
                );
                Ok(
                    ToolOutput::new(format!("Failed to connect to '{}': {:#}{}", server_name, e, auth_hint))
                        .with_title("MCP: Connection failed")
                        .with_verdict(horon_agent_tool_types::ToolVerdict::Failed),
                )
            }
        }
    }

    async fn disconnect_server(&self, params: McpToolInput, session_id: &str) -> Result<ToolOutput> {
        let server_name = params
            .server
            .ok_or_else(|| anyhow::anyhow!("'server' is required for disconnect action"))?;
        ensure_mcp_server_allowed(session_id, &server_name)?;

        let manager = self.manager.read().await;
        let connected = manager.connected_servers().await;

        if !connected.contains(&server_name) {
            return Ok(ToolOutput::new(format!(
                "Server '{}' is not connected.\n\nConnected servers: {}",
                server_name,
                if connected.is_empty() {
                    "(none)".to_string()
                } else {
                    connected.join(", ")
                }
            ))
            .with_title("MCP: Not connected"));
        }
        drop(manager);

        let manager = self.manager.read().await;
        manager.disconnect(&server_name).await?;
        drop(manager);

        // Unregister tools for this server
        if let Some(registry) = self.registry.as_ref().and_then(|registry| registry.upgrade()) {
            let removed = registry.unregister_mcp_server(&server_name).await;
            let connected = self.manager.read().await.connected_servers().await;
            registry
                .refresh_mcp_tools(
                    crate::mcp::create_mcp_tools(Arc::clone(&self.manager)).await,
                    &connected,
                )
                .await;
            registry.clear_mcp_connection(&server_name);
            crate::logging::event_info(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "tools_unregistered".to_string()),
                    ("server", server_name.clone()),
                    ("removed_tool_count", removed.len().to_string()),
                ],
            );
        }

        Ok(
            ToolOutput::new(format!("Disconnected from MCP server '{}'", server_name))
                .with_title(format!("MCP: Disconnected {}", server_name)),
        )
    }

    async fn reload_config(&self, session_id: &str) -> Result<ToolOutput> {
        // Load fresh config, resolved against the session's project directory
        // rather than the server process cwd (issue #420).
        let config = self.manager.read().await.load_fresh_config();

        if config.servers.is_empty() {
            // Unregister all existing MCP tools before reporting empty
            if let Some(registry) = self.registry.as_ref().and_then(|registry| registry.upgrade()) {
                registry.unregister_prefix("mcp__").await;
                registry.replace_mcp_connections(&[], &[]);
            }
            let file = crate::storage::home_file("mcp.json");
            return Ok(ToolOutput::new(format!(
                "No servers found in config.\n\n\
                Add servers to {file} (global) or .horon/mcp.json (project):\n\
                {{\n  \"servers\": {{\n    \"server-name\": {{\n      \"command\": \"/path/to/server\",\n      \"args\": [],\n      \"env\": {{}},\n      \"shared\": true\n    }}\n  }}\n}}\n\n\
                .claude/mcp.json is also supported for compatibility."
            )).with_title("MCP: Empty config"));
        }

        // Unregister all existing MCP server tools before reload
        if let Some(registry) = self.registry.as_ref().and_then(|registry| registry.upgrade()) {
            registry.unregister_prefix("mcp__").await;
        }

        let mut manager = self.manager.write().await;
        let (successes, failures) = manager.reload().await?;

        let servers = manager.connected_servers().await;
        let all_tools = manager.all_tools().await;
        drop(manager);

        // Re-register tools from fresh connections
        if let Some(registry) = self.registry.as_ref().and_then(|registry| registry.upgrade()) {
            let mcp_tools = crate::mcp::create_mcp_tools(Arc::clone(&self.manager)).await;
            registry.reconcile_mcp_tools(mcp_tools).await;
            registry.replace_mcp_connections(&servers, &failures);
        }

        let enabled_count = config.servers.values().filter(|cfg| cfg.is_enabled()).count();
        let disabled_count = config.servers.len() - enabled_count;
        let mut output = format!("Reloaded MCP config. Connected: {}/{}\n\n", successes, enabled_count);
        if disabled_count > 0 {
            output.push_str(&format!(
                "{} server(s) disabled in config (kept, not spawned).\n\n",
                disabled_count
            ));
        }

        // Show failures first
        if !failures.is_empty() {
            crate::logging::event_warn(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "reload_connect_failures".to_string()),
                    ("session_id", session_id.to_string()),
                    ("failure_count", failures.len().to_string()),
                    (
                        "servers",
                        failures
                            .iter()
                            .map(|(name, _)| name.clone())
                            .collect::<Vec<_>>()
                            .join(","),
                    ),
                ],
            );
            output.push_str("## Connection Failures\n");
            for (name, error) in &failures {
                output.push_str(&format!("  - {}: {}\n", name, error));
            }
            output.push('\n');
        }

        let names = crate::mcp::dispatch_names(&all_tools);
        for server in &servers {
            output.push_str(&format!("## {}\n", server));
            let server_names: Vec<&str> = all_tools
                .iter()
                .zip(&names)
                .filter(|((owner, _), _)| owner == server)
                .map(|(_, name)| name.as_str())
                .collect();
            if !server_names.is_empty() {
                output.push_str("  - ");
                output.push_str(&listed_names(&server_names, "\n  - "));
                output.push('\n');
            }
            output.push('\n');
        }

        Ok(ToolOutput::new(output).with_title("MCP: Reloaded"))
    }
}

impl super::Registry {
    /// Drop one server's recorded connection state (for example on disconnect).
    pub(crate) fn clear_mcp_connection(&self, server: &str) {
        let mut index = self.mcp_policy.write().unwrap_or_else(|e| e.into_inner());
        if index.connections.remove(server).is_some() {
            index.surface_version.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    /// Replace all recorded connection states with a fresh connected/failed snapshot.
    pub(crate) fn replace_mcp_connections(&self, connected: &[String], failures: &[(String, String)]) {
        let mut index = self.mcp_policy.write().unwrap_or_else(|e| e.into_inner());
        index.connections.clear();
        index
            .connections
            .extend(connected.iter().map(|s| (s.clone(), super::McpConnection::Connected)));
        index.connections.extend(
            failures
                .iter()
                .map(|(s, e)| (s.clone(), super::McpConnection::Failed(e.clone()))),
        );
        index.surface_version.send_modify(|v| *v = v.wrapping_add(1));
    }
}
