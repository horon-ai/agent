use super::{Tool, ToolContext, ToolEffects, ToolOutput};
use crate::config::{CustomWebSearchConfig, CustomWebSearchMethod, WebSearchEngine};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

/// Web search using DuckDuckGo or Bing (HTML scraping, with optional Bing API)
///
/// Like [`super::webfetch::WebFetchTool`], no HTTP client is held: building one
/// parses the whole TLS trust store, and this tool is constructed when the
/// registry is built at `serve` startup, long before any search runs.
/// `provider::shared_http_client()` is already process-wide, so the call sites
/// ask for it directly.
pub struct WebSearchTool;

impl WebSearchTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebSearchInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    query: String,
    #[serde(default)]
    num_results: Option<usize>,
    #[serde(default)]
    engine: Option<WebSearchEngine>,
    #[serde(default)]
    bing_market: Option<String>,
}

#[derive(Debug)]
struct SearchResult {
    title: String,
    url: String,
    snippet: String,
}

#[derive(Clone, Copy)]
struct BingSearchOptions<'a> {
    market: &'a str,
    configured_api_key: Option<&'a str>,
    api_key_env: &'a str,
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        horon_agent_message_types::provider_native::LOCAL_WEBSEARCH_DESCRIPTION
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read().union(ToolEffects::network())
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "intent": super::intent_schema_property(),
                "query": {
                    "type": "string",
                    "description": "Search query."
                },
                "num_results": {
                    "type": "integer",
                    "description": "Max results."
                },
                "engine": {
                    "type": "string",
                    "enum": ["duckduckgo", "bing", "searxng", "custom"],
                    "description": "Engine. Default: configured engine; custom uses websearch.custom."
                },
                "bing_market": {
                    "type": "string",
                    "description": "Optional Bing market, e.g. en-US or zh-CN. Defaults to HORON_AGENT_BING_MARKET or en-US."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: WebSearchInput = serde_json::from_value(input)?;
        let query = params.query.trim();
        if query.is_empty() {
            anyhow::bail!("query must not be empty");
        }
        let num_results = params.num_results.unwrap_or(8).clamp(1, 20);

        let config = crate::config::config();
        let engines = local_engine_order(
            params.engine.unwrap_or(config.websearch.engine),
            &config.websearch.fallback_engines,
        );

        let market = params.bing_market.as_deref().unwrap_or(&config.websearch.bing_market);
        let mut tried = Vec::new();
        for (index, engine) in engines.into_iter().enumerate() {
            let options = BingSearchOptions {
                market,
                configured_api_key: config.websearch.bing_api_key.as_deref(),
                api_key_env: &config.websearch.bing_api_key_env,
            };
            let search = self.search_with_engine(engine, query, num_results, options, index == 0);
            let answer = match tokio::time::timeout(ENGINE_TIMEOUT, search).await {
                Ok(answer) => answer,
                Err(_) => Err(anyhow::anyhow!("no answer in {} seconds", ENGINE_TIMEOUT.as_secs())),
            };
            match answer {
                Ok(found) if !found.is_empty() => {
                    return Ok(ToolOutput::new(show_results(query, engine, &found, &tried)));
                }
                answer => tried.push((engine, answer.err())),
            }
        }
        nothing_found(query, &tried).map(ToolOutput::new)
    }
}

/// How long one engine may take. The next one is asked after it.
const ENGINE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Some endpoints return whole pages. Those are for `webfetch` to read.
const MAX_TITLE_CHARS: usize = 200;
const MAX_SNIPPET_CHARS: usize = 600;

/// An engine that gave no results, and its error if it had one.
type Tried = (WebSearchEngine, Option<anyhow::Error>);

fn show_results(query: &str, engine: WebSearchEngine, results: &[SearchResult], tried: &[Tried]) -> String {
    let mut output = format!("Search results for: {query}\n");
    if tried.iter().any(|(_, error)| error.is_some()) {
        output.push_str(&format!("(From {}, after:\n{})\n", engine.as_str(), list_tried(tried)));
    }
    for (i, result) in results.iter().enumerate() {
        let title = shortened(&result.title, MAX_TITLE_CHARS);
        let snippet = shortened(&result.snippet, MAX_SNIPPET_CHARS);
        output.push_str(&format!("\n{}. **{title}**\n   {}\n   {snippet}\n", i + 1, result.url));
    }
    output
}

/// The answer when no engine has results: an error if none could look.
fn nothing_found(query: &str, tried: &[Tried]) -> Result<String> {
    let list = list_tried(tried);
    if tried.iter().all(|(_, error)| error.is_some()) {
        anyhow::bail!(
            "No search engine could be used:\n{list}\n\
             DuckDuckGo and Bing block some machines, servers above all. A SearXNG instance \
             (`[websearch] searxng_url`) or a JSON endpoint (`[websearch.custom]`) works there."
        );
    }
    Ok(format!(
        "No results found for: {query}\n{list}\nTry other words or another `engine`."
    ))
}

fn list_tried(tried: &[Tried]) -> String {
    let lines = tried.iter().map(|(engine, error)| match error {
        Some(error) => format!("- {}: {error:#}", engine.as_str()),
        None => format!("- {}: no results", engine.as_str()),
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// `text` on one line, without the marks engines put around the words found.
fn shortened(text: &str, limit: usize) -> String {
    let marked = search_regex::highlight().map_or(text.into(), |mark| mark.replace_all(text, ""));
    let line = marked.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(limit) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line,
    }
}

/// Whether `url` is on `domain` or one of its subdomains.
fn is_on(url: &str, domain: &str) -> bool {
    let parsed = reqwest::Url::parse(url);
    parsed.is_ok_and(|url| {
        let host = url.host_str().unwrap_or("");
        host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
    })
}

impl WebSearchTool {
    async fn search_with_engine(
        &self,
        engine: WebSearchEngine,
        query: &str,
        num_results: usize,
        bing: BingSearchOptions<'_>,
        allow_bing_api: bool,
    ) -> Result<Vec<SearchResult>> {
        match engine {
            WebSearchEngine::Duckduckgo => self.search_duckduckgo(query, num_results).await,
            WebSearchEngine::Bing => self.search_bing(query, num_results, bing, allow_bing_api).await,
            WebSearchEngine::Searxng => self.search_searxng(query, num_results).await,
            WebSearchEngine::Custom => {
                let config = crate::config::config();
                let custom = config
                    .websearch
                    .custom
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Custom search requires [websearch.custom] configuration"))?;
                search_custom(custom, query, num_results).await
            }
            // Provider-native search never reaches the local tool: engine order
            // filters it out. Kept for exhaustiveness.
            WebSearchEngine::Native => Ok(Vec::new()),
        }
    }

    async fn search_duckduckgo(&self, query: &str, num_results: usize) -> Result<Vec<SearchResult>> {
        // DuckDuckGo's HTML endpoint now serves an anti-bot "anomaly" challenge
        // (HTTP 202, no results) for plain GET requests. Submitting the query as
        // a POST form, the same way the real HTML page does, still returns the
        // standard results markup with a 200.
        let response = crate::provider::shared_http_client()
            .post("https://html.duckduckgo.com/html/")
            .header(
                reqwest::header::USER_AGENT,
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
            )
            .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .form(&[("q", query), ("kl", "us-en")])
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!("Search failed with status: {}", response.status()));
        }

        let body = response.text().await?;
        let results = parse_ddg_results(&body, num_results);
        if results.is_empty()
            && let Some(reason) = detect_anti_bot_page(&body)
        {
            return Err(anyhow::anyhow!(
                "DuckDuckGo served an anti-bot challenge page ({reason}) instead of \
                 results. This is commonly caused by TLS fingerprinting or IP \
                 reputation on Linux."
            ));
        }

        Ok(results)
    }

    async fn search_bing(
        &self,
        query: &str,
        num_results: usize,
        options: BingSearchOptions<'_>,
        allow_api: bool,
    ) -> Result<Vec<SearchResult>> {
        if allow_api {
            if let Some(api_key) = options.configured_api_key.filter(|key| !key.trim().is_empty()) {
                return self.search_bing_api(query, num_results, options.market, api_key).await;
            }
            if let Ok(api_key) = std::env::var(options.api_key_env)
                && !api_key.trim().is_empty()
            {
                return self.search_bing_api(query, num_results, options.market, &api_key).await;
            }
        }

        self.search_bing_html(query, num_results, options.market).await
    }

    async fn search_bing_api(
        &self,
        query: &str,
        num_results: usize,
        market: &str,
        api_key: &str,
    ) -> Result<Vec<SearchResult>> {
        let response = crate::provider::shared_http_client()
            .get("https://api.bing.microsoft.com/v7.0/search")
            .query(&[("q", query), ("count", &num_results.to_string()), ("mkt", market)])
            .header("Ocp-Apim-Subscription-Key", api_key)
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!(
                "Bing API search failed with status: {}",
                response.status()
            ));
        }

        Ok(parse_bing_api_results(response.json().await?, num_results))
    }

    async fn search_bing_html(&self, query: &str, num_results: usize, market: &str) -> Result<Vec<SearchResult>> {
        let url = format!(
            "https://www.bing.com/search?q={}&mkt={}",
            urlencoding::encode(query),
            urlencoding::encode(market)
        );

        let response = crate::provider::shared_http_client()
            .get(&url)
            .header(
                reqwest::header::USER_AGENT,
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
            )
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!("Bing search failed with status: {}", response.status()));
        }

        let body = response.text().await?;
        let results = parse_bing_html_results(&body, num_results);
        if results.is_empty()
            && let Some(reason) = detect_anti_bot_page(&body)
        {
            return Err(anyhow::anyhow!(
                "Bing served an anti-bot challenge page ({reason}) instead of results."
            ));
        }

        Ok(results)
    }

    /// Query a user-configured SearXNG instance via its JSON API. SearXNG is a
    /// self-hostable metasearch engine; because the request goes to an instance
    /// the user controls (or a public one they trust), it sidesteps the TLS
    /// fingerprinting / IP-reputation blocks that DuckDuckGo and Bing apply to
    /// scraped requests on some hosts (see issue #270).
    async fn search_searxng(&self, query: &str, num_results: usize) -> Result<Vec<SearchResult>> {
        let config = crate::config::config();
        let base = config
            .websearch
            .searxng_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .map(|u| u.to_string())
            .or_else(|| {
                match std::env::var(&config.websearch.searxng_url_env) {
                    Ok(url) => Some(url).filter(|u| !u.trim().is_empty()),
                    Err(std::env::VarError::NotPresent) => None,
                    Err(std::env::VarError::NotUnicode(_)) => {
                        // Report the configuration problem, not its potentially secret bytes.
                        crate::logging::warn("SearXNG URL environment variable is not valid Unicode");
                        None
                    }
                }
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "SearXNG engine selected but no instance URL configured. Set \
                     `websearch.searxng_url` in your config or the {} environment \
                     variable to a SearXNG base URL (e.g. https://searx.example.org).",
                    config.websearch.searxng_url_env
                )
            })?;

        let endpoint = format!("{}/search", base.trim_end_matches('/'));
        let response = crate::provider::shared_http_client()
            .get(&endpoint)
            .query(&[("q", query), ("format", "json")])
            .header(
                reqwest::header::USER_AGENT,
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
            )
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await?;

        if !response.status().is_success() {
            let disabled = response.status() == reqwest::StatusCode::FORBIDDEN;
            let hint = if disabled {
                ". Its settings may not allow the JSON format"
            } else {
                ""
            };
            anyhow::bail!("status {} from {endpoint}{hint}", response.status());
        }

        let parsed: SearxngResponse = response.json().await.map_err(|err| {
            anyhow::anyhow!(
                "SearXNG returned a non-JSON response ({err}). The instance may have \
                 the JSON format disabled; enable `formats: [html, json]` in its settings."
            )
        })?;

        Ok(parse_searxng_results(parsed, num_results))
    }
}

fn validate_custom(config: &CustomWebSearchConfig) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(&config.endpoint)
        .map_err(|_| anyhow::anyhow!("Custom search endpoint must be an absolute HTTP(S) URL"))?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "Custom search endpoint must be an absolute HTTP(S) URL"
    );
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Custom search endpoint must not contain userinfo; use headers or header_env"
    );
    anyhow::ensure!(
        url.fragment().is_none(),
        "Custom search endpoint must not contain a fragment"
    );
    anyhow::ensure!(
        !config.query_param.trim().is_empty(),
        "Custom search query_param must not be empty"
    );
    if let Some(count) = &config.count_param {
        anyhow::ensure!(
            !count.trim().is_empty() && count != &config.query_param,
            "Custom search count_param must be nonempty and different from query_param"
        );
    }
    anyhow::ensure!(config.body.is_object(), "Custom search body must be a JSON object");
    for (name, pointer) in [
        ("results_pointer", &config.results_pointer),
        ("title_pointer", &config.title_pointer),
        ("url_pointer", &config.url_pointer),
        ("snippet_pointer", &config.snippet_pointer),
    ] {
        let mut chars = pointer.chars();
        let mut valid = pointer.is_empty() || pointer.starts_with('/');
        while let Some(c) = chars.next() {
            if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
                valid = false;
            }
        }
        anyhow::ensure!(valid, "Custom search {name} must be a valid JSON pointer");
    }
    Ok(url)
}

fn custom_request(
    client: &reqwest::Client,
    config: &CustomWebSearchConfig,
    query: &str,
    count: usize,
    env: impl Fn(&str) -> Option<String>,
) -> Result<reqwest::Request> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    let mut url = validate_custom(config)?;
    let mut params = config.params.clone();
    let mut body = config.body.clone();
    match config.method {
        CustomWebSearchMethod::Get => {
            params.insert(config.query_param.clone(), query.into());
            if let Some(name) = &config.count_param {
                params.insert(name.clone(), count.to_string());
            }
        }
        CustomWebSearchMethod::Post => {
            body[&config.query_param] = json!(query);
            if let Some(name) = &config.count_param {
                body[name] = json!(count);
            }
        }
    }
    // Configured parameters replace endpoint query keys, rather than producing
    // ambiguous duplicate keys. Preserve other endpoint parameters.
    let existing: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !params.contains_key(k.as_ref()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.set_query(None);
    if !existing.is_empty() || !params.is_empty() {
        url.query_pairs_mut().extend_pairs(existing).extend_pairs(params);
    }
    let mut headers = HeaderMap::new();
    for (name, value) in &config.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow::anyhow!("Custom search headers contains an invalid header name"))?;
        let mut value = HeaderValue::from_str(value)
            .map_err(|_| anyhow::anyhow!("Custom search headers contains an invalid header value"))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    for (name, variable) in &config.header_env {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow::anyhow!("Custom search header_env contains an invalid header name"))?;
        anyhow::ensure!(
            !variable.is_empty() && !variable.contains(['=', '\0']),
            "Custom search header_env contains an invalid environment variable name"
        );
        let value = env(variable)
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("Custom search header_env variable {variable} is missing or empty"))?;
        let mut value = HeaderValue::from_str(&value)
            .map_err(|_| anyhow::anyhow!("Custom search header_env contains an invalid header value"))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    let builder = match config.method {
        CustomWebSearchMethod::Get => client.get(url),
        CustomWebSearchMethod::Post => client.post(url).json(&body),
    };
    builder
        .headers(headers)
        .build()
        .map_err(|e| anyhow::anyhow!("Custom search request failed: {}", e.without_url()))
}

fn custom_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    // Never forward user-configured credentials to redirect destinations.
    let built = reqwest::Client::builder()
        .use_preconfigured_tls(horon_agent_platform::tls_client_config().as_ref().clone())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|_| anyhow::anyhow!("Custom search HTTP client initialization failed"))?;
    Ok(CLIENT.get_or_init(|| built))
}

async fn search_custom(config: &CustomWebSearchConfig, query: &str, count: usize) -> Result<Vec<SearchResult>> {
    let count = count.clamp(1, 20);
    let client = custom_http_client()?;
    let request = custom_request(client, config, query, count, |name| {
        match std::env::var(name) {
            Ok(value) => Some(value),
            Err(error) => {
                // The request builder returns the missing-credential error to the
                // caller. Record why resolution failed without exposing credentials.
                let reason = match error {
                    std::env::VarError::NotPresent => "not set",
                    std::env::VarError::NotUnicode(_) => "not valid Unicode",
                };
                crate::logging::warn(&format!("Custom search credential variable {name} is {reason}"));
                None
            }
        }
    })?;
    let response = client
        .execute(request)
        .await
        .map_err(|e| anyhow::anyhow!("Custom search request failed: {}", e.without_url()))?;
    anyhow::ensure!(
        response.status().is_success(),
        "Custom search failed with HTTP status {}",
        response.status()
    );
    let body: Value = response
        .json()
        .await
        .map_err(|e| anyhow::anyhow!("Custom search response is not valid JSON: {}", e.without_url()))?;
    parse_custom_results(&body, config, count)
}

fn parse_custom_results(body: &Value, config: &CustomWebSearchConfig, count: usize) -> Result<Vec<SearchResult>> {
    let items = body
        .pointer(&config.results_pointer)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("Custom search results_pointer must resolve to a JSON array"))?;
    Ok(items
        .iter()
        .filter_map(|item| {
            let url = item.pointer(&config.url_pointer)?.as_str()?.trim();
            if url.is_empty() {
                return None;
            }
            let title = item
                .pointer(&config.title_pointer)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(url);
            let snippet = item
                .pointer(&config.snippet_pointer)
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(SearchResult {
                title: html_decode(title),
                url: url.into(),
                snippet: html_decode(snippet),
            })
        })
        .take(count)
        .collect())
}

/// Map a parsed SearXNG JSON response to `SearchResult`s, dropping entries with
/// empty URLs and capping to `num_results`.
fn parse_searxng_results(response: SearxngResponse, num_results: usize) -> Vec<SearchResult> {
    let found = response.results.into_iter().filter_map(|result| {
        let url = result.url.filter(|url| !url.trim().is_empty())?;
        let title = result.title.filter(|title| !title.trim().is_empty());
        Some(SearchResult {
            title: html_decode(title.as_ref().unwrap_or(&url)),
            snippet: html_decode(&result.content.unwrap_or_default()),
            url,
        })
    });
    found.take(num_results).collect()
}

mod search_regex {
    use regex::Regex;
    use std::sync::OnceLock;

    fn compile_regex(pattern: &str, label: &str) -> Option<Regex> {
        match Regex::new(pattern) {
            Ok(regex) => Some(regex),
            Err(err) => {
                crate::logging::warn(&format!("web_search: failed to compile static regex {label}: {}", err));
                None
            }
        }
    }

    macro_rules! static_regex {
        ($name:ident, $pat:expr_2021) => {
            pub fn $name() -> Option<&'static Regex> {
                static RE: OnceLock<Option<Regex>> = OnceLock::new();
                RE.get_or_init(|| compile_regex($pat, stringify!($name))).as_ref()
            }
        };
    }

    static_regex!(
        result_link,
        r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]*)"[^>]*>(.*?)</a>"#
    );
    static_regex!(result_snippet, r#"(?s)<a[^>]*class="result__snippet"[^>]*>(.*?)</a>"#);
    static_regex!(tag, r"<[^>]+>");
    static_regex!(highlight, r"(?i)</?(?:b|strong|em|mark)>");
    static_regex!(
        bing_result_block,
        r#"(?s)<li[^>]*class="[^"]*\bb_algo\b[^"]*"[^>]*>(.*?)</li>"#
    );
    static_regex!(
        bing_link,
        r#"(?s)<h2[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>\s*</h2>"#
    );
    static_regex!(
        bing_caption,
        r#"(?s)<div[^>]*class="[^"]*\bb_caption\b[^"]*"[^>]*>.*?<p[^>]*>(.*?)</p>"#
    );
}

#[derive(Deserialize)]
struct SearxngResponse {
    #[serde(default)]
    results: Vec<SearxngResult>,
}

/// Every field may be missing or null: engines behind the instance fill in
/// what they have.
#[derive(Deserialize)]
struct SearxngResult {
    title: Option<String>,
    url: Option<String>,
    content: Option<String>,
}

#[derive(Deserialize)]
struct BingApiResponse {
    #[serde(rename = "webPages")]
    web_pages: Option<BingWebPages>,
}

#[derive(Deserialize)]
struct BingWebPages {
    value: Vec<BingWebPage>,
}

#[derive(Deserialize)]
struct BingWebPage {
    name: String,
    url: String,
    #[serde(default)]
    snippet: String,
}

fn parse_bing_api_results(response: BingApiResponse, max_results: usize) -> Vec<SearchResult> {
    response
        .web_pages
        .map(|pages| {
            pages
                .value
                .into_iter()
                .take(max_results)
                .map(|page| SearchResult {
                    title: page.name,
                    url: page.url,
                    snippet: page.snippet,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_bing_html_results(html: &str, max_results: usize) -> Vec<SearchResult> {
    let mut results = Vec::new();
    let (Some(block_re), Some(link_re), Some(caption_re), Some(tag_re)) = (
        search_regex::bing_result_block(),
        search_regex::bing_link(),
        search_regex::bing_caption(),
        search_regex::tag(),
    ) else {
        return results;
    };

    for block in block_re.captures_iter(html) {
        if results.len() >= max_results {
            break;
        }
        let Some(link) = link_re.captures(&block[1]) else {
            continue;
        };
        let href = html_decode(&link[1]);
        // Bing wraps every organic result in a `bing.com/ck/a` click-tracking
        // redirect carrying the target as `u=a1<base64url>`. Read the target
        // from it; any other bing.com link (an ad) is still skipped.
        let url = bing_click_target(&href).unwrap_or(href);
        if !url.starts_with("http") || is_on(&url, "bing.com") {
            continue;
        }
        let title = html_decode(&tag_re.replace_all(&link[2], ""));
        let snippet = caption_re
            .captures(&block[1])
            .map(|cap| html_decode(&tag_re.replace_all(&cap[1], "")))
            .unwrap_or_default();
        results.push(SearchResult { title, url, snippet });
    }

    results
}

/// The page a Bing `/ck/a` click-tracking link points to.
fn bing_click_target(href: &str) -> Option<String> {
    use base64::Engine as _;
    if !href.contains("bing.com/ck/a") {
        return None;
    }
    let query = href.split_once('?')?.1;
    let encoded = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("u="))?
        .strip_prefix("a1")?;
    // A target that does not decode is no target: the link is skipped.
    let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded.trim_end_matches('=')) else {
        return None;
    };
    let Ok(url) = String::from_utf8(bytes) else {
        return None;
    };
    Some(url)
}

fn parse_ddg_results(html: &str, max_results: usize) -> Vec<SearchResult> {
    let mut results = Vec::new();

    let (Some(result_link), Some(result_snippet), Some(tag)) = (
        search_regex::result_link(),
        search_regex::result_snippet(),
        search_regex::tag(),
    ) else {
        return results;
    };

    let links: Vec<_> = result_link.captures_iter(html).collect();
    let end_of = |found: &regex::Captures<'_>| found.get(0).map_or(0, |all| all.end());
    let start_of = |found: &regex::Captures<'_>| found.get(0).map_or(html.len(), |all| all.start());

    for (i, link_cap) in links.iter().enumerate() {
        if results.len() >= max_results {
            break;
        }

        let href = html_decode(&link_cap[1]);
        let url = decode_ddg_url(&href);
        let title = html_decode(&tag.replace_all(&link_cap[2], ""));

        if !url.starts_with("http") || is_on(&url, "duckduckgo.com") {
            continue;
        }

        // A result may have no snippet. The next one's isn't its own.
        let own = &html[end_of(link_cap)..links.get(i + 1).map_or(html.len(), start_of)];
        let snippet = result_snippet
            .captures(own)
            .map_or_else(String::new, |found| html_decode(&tag.replace_all(&found[1], "")));

        results.push(SearchResult { title, url, snippet });
    }

    results
}

/// Detect whether an HTML body is an anti-bot/captcha challenge rather than a
/// real results page. DuckDuckGo (and similar) serve these with HTTP 200, so a
/// successful status plus zero parsed results is ambiguous without this check.
///
/// Returns a short human-readable reason when a challenge page is detected.
fn detect_anti_bot_page(html: &str) -> Option<&'static str> {
    let lowered = html.to_ascii_lowercase();
    const MARKERS: &[(&str, &str)] = &[
        ("anomaly-modal", "anomaly challenge"),
        ("anomaly.js", "anomaly challenge"),
        ("dpn=1", "anomaly challenge"),
        ("captcha", "captcha"),
        ("g-recaptcha", "recaptcha"),
        ("are you a robot", "bot check"),
        ("unusual traffic", "bot check"),
        ("verify you are human", "human verification"),
        ("challenge-platform", "cloudflare challenge"),
        ("cf-challenge", "cloudflare challenge"),
    ];
    for (needle, reason) in MARKERS {
        if lowered.contains(needle) {
            return Some(reason);
        }
    }
    None
}

fn decode_ddg_url(url: &str) -> String {
    // DDG wraps URLs like //duckduckgo.com/l/?uddg=ACTUAL_URL&...
    if let Some(uddg_start) = url.find("uddg=") {
        let start = uddg_start + 5;
        let end = url[start..].find('&').map(|i| start + i).unwrap_or(url.len());
        let encoded = &url[start..end];
        urlencoding::decode(encoded)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| encoded.to_string())
    } else {
        url.to_string()
    }
}

/// Many endpoints return the entities of the page also in JSON.
fn html_decode(s: &str) -> String {
    let decoded = super::webfetch::html::decode_entities(s);
    decoded.replace('\u{a0}', " ").trim().to_string()
}

/// Engines the local tool tries, in order. `native` is provider-side and never
/// runs locally: when it is preferred (e.g. the active provider has no server
/// search), the local fallbacks run, defaulting to DuckDuckGo then Bing.
fn local_engine_order(preferred: WebSearchEngine, fallbacks: &[WebSearchEngine]) -> Vec<WebSearchEngine> {
    let mut engines: Vec<WebSearchEngine> = std::iter::once(preferred)
        .chain(fallbacks.iter().copied())
        .filter(|engine| engine.is_local())
        .collect();
    if engines.is_empty() {
        engines = vec![WebSearchEngine::Duckduckgo, WebSearchEngine::Bing];
    }
    let mut seen = std::collections::HashSet::new();
    engines.retain(|engine| seen.insert(*engine));
    engines
}

#[cfg(test)]
#[path = "websearch_tests.rs"]
mod tests;
