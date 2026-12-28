pub(super) mod html;

use super::{Tool, ToolContext, ToolEffects, ToolOutput, artifacts};
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const MAX_SIZE: usize = 5 * 1024 * 1024; // 5MB
/// Context budget for the text handed back to the model. Full pages routinely
/// exceed 150 KB (~40k tokens); the rest is saved as an `artifact://`.
const WEBFETCH_OUTPUT_BUDGET_BYTES: usize = 40_000;
/// How much an error page may say about the error.
const ERROR_BODY_CHARS: usize = 500;
const DEFAULT_TIMEOUT: u64 = 30;
const MAX_TIMEOUT: u64 = 120;

/// Fetches a URL and returns its text.
///
/// The HTTP client is not a field: constructing it parses the entire TLS trust
/// store (449 anchors in this build), and the registry is built at `serve`
/// startup, so holding a client here charges every daemon start for work only a
/// real fetch needs. `provider::shared_http_client()` is already a process-wide
/// `OnceLock`, so asking for it at the call site builds it on first request and
/// shares it with every other tool.
const MAX_REDIRECTS: usize = 10;

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 0 // 0.0.0.0/8 ("this network")
        || o[0] == 10 // 10.0.0.0/8 (RFC 1918)
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // 100.64.0.0/10 (CGNAT / cloud metadata)
        || o[0] == 127 // 127.0.0.0/8 (loopback)
        || (o[0] == 169 && o[1] == 254) // 169.254.0.0/16 (link-local / IMDS)
        || (o[0] == 172 && (16..=31).contains(&o[1])) // 172.16.0.0/12 (RFC 1918)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 (IETF protocol assignments)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2) // 192.0.2.0/24 (TEST-NET-1)
        || (o[0] == 192 && o[1] == 88 && o[2] == 99) // 192.88.99.0/24 (retired 6to4)
        || (o[0] == 192 && o[1] == 168) // 192.168.0.0/16 (RFC 1918)
        || (o[0] == 198 && (18..=19).contains(&o[1])) // 198.18.0.0/15 (benchmarking)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100) // 198.51.100.0/24 (TEST-NET-2)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113) // 203.0.113.0/24 (TEST-NET-3)
        || o[0] >= 224 // 224.0.0.0/4 multicast + 240.0.0.0/4 reserved + 255.255.255.255 broadcast
}

fn is_disallowed_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped);
    }
    let s = ip.segments();
    // IPv4-compatible retired ::/96 (also covers :: and ::1).
    if s[..6] == [0; 6] {
        return true;
    }
    // NAT64 (64:ff9b::/96 and 64:ff9b:1::/48) embedding an internal IPv4 address.
    if s[0] == 0x0064 && s[1] == 0xff9b {
        let embedded = Ipv4Addr::from(((s[6] as u32) << 16) | (s[7] as u32));
        if is_disallowed_ipv4(embedded) {
            return true;
        }
    }
    // 6to4 (2002::/16) embedding an internal IPv4 address.
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((s[1] as u32) << 16) | (s[2] as u32));
        if is_disallowed_ipv4(embedded) {
            return true;
        }
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_unique_local() // fc00::/7
        || ip.is_unicast_link_local() // fe80::/10
        || (s[0] & 0xffc0) == 0xfec0 // fec0::/10 retired site-local
        || (s[0] == 0x2001 && s[1] == 0x0db8) // 2001:db8::/32 documentation
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0) // 100::/64 discard
}

pub(crate) fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6),
    }
}

fn is_blocked_hostname(host: &str) -> bool {
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    normalized.is_empty()
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
        || normalized.ends_with(".internal")
        || normalized == "ip6-localhost"
        || normalized == "ip6-loopback"
}

fn validate_url_syntax(raw: &str) -> Result<reqwest::Url> {
    if !raw.starts_with("http://") && !raw.starts_with("https://") {
        return Err(anyhow::anyhow!("URL must start with http:// or https://"));
    }
    let parsed = reqwest::Url::parse(raw).context("Invalid URL")?;
    anyhow::ensure!(
        matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some(),
        "URL must be an absolute http:// or https:// URL"
    );
    Ok(parsed)
}

async fn validate_public_target(url: &reqwest::Url) -> Result<()> {
    match url.host() {
        Some(url::Host::Ipv4(v4)) => {
            if is_disallowed_ipv4(v4) {
                return Err(anyhow::anyhow!(
                    "Blocked non-public IPv4 target `{v4}` (loopback, private, link-local, or reserved)"
                ));
            }
            Ok(())
        }
        Some(url::Host::Ipv6(v6)) => {
            if is_disallowed_ipv6(v6) {
                return Err(anyhow::anyhow!(
                    "Blocked non-public IPv6 target `{v6}` (loopback, private, link-local, or reserved)"
                ));
            }
            Ok(())
        }
        Some(url::Host::Domain(domain)) => {
            if is_blocked_hostname(domain) {
                return Err(anyhow::anyhow!("Blocked local or internal hostname `{domain}`"));
            }
            if let Ok(ip) = domain.parse::<IpAddr>() {
                if is_disallowed_ip(ip) {
                    return Err(anyhow::anyhow!("Blocked non-public IP target `{ip}`"));
                }
                return Ok(());
            }
            let port = url.port_or_known_default().unwrap_or(80);
            if let Ok(resolved) = tokio::net::lookup_host((domain, port)).await {
                let addrs: Vec<SocketAddr> = resolved.collect();
                if let Some(disallowed) = addrs.iter().find(|addr| is_disallowed_ip(addr.ip())) {
                    return Err(anyhow::anyhow!(
                        "Blocked target `{domain}` resolving to non-public address {}",
                        disallowed.ip()
                    ));
                }
            }
            Ok(())
        }
        None => Err(anyhow::anyhow!("URL must include a host")),
    }
}

struct PublicOnlyDnsResolver;

impl reqwest::dns::Resolve for PublicOnlyDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            if is_blocked_hostname(&host) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Blocked local or internal hostname `{host}`"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let resolved = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let addrs: Vec<SocketAddr> = resolved.collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("Host `{host}` resolved to no addresses"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            if let Some(disallowed) = addrs.iter().find(|addr| is_disallowed_ip(addr.ip())) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "Blocked target `{host}` resolving to non-public address {}",
                        disallowed.ip()
                    ),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

struct WebFetchClientInitError(String);

fn webfetch_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, WebFetchClientInitError>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .use_preconfigured_tls(horon_agent_platform::tls_client_config().as_ref().clone())
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(PublicOnlyDnsResolver))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|err| WebFetchClientInitError(format!("Failed to initialize webfetch HTTP client: {err}")))
    }) {
        Ok(client) => Ok(client),
        Err(err) => Err(anyhow::anyhow!(err.0.clone())),
    }
}

async fn send_validated_get(
    client: &reqwest::Client,
    initial: reqwest::Url,
    timeout: u64,
    validate: impl Fn(&reqwest::Url) -> futures::future::BoxFuture<'static, Result<()>>,
) -> Result<(reqwest::Url, reqwest::Response)> {
    let timeout = timeout.clamp(1, MAX_TIMEOUT);
    let mut current = initial;
    for _hop in 0..=MAX_REDIRECTS {
        validate(&current).await?;
        let response = client
            .get(current.clone())
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (compatible; HoronAgent/1.0)")
            .timeout(Duration::from_secs(timeout))
            .send()
            .await?;

        if response.status().is_redirection() {
            let Some(location) = response.headers().get(reqwest::header::LOCATION) else {
                return Ok((current, response));
            };
            let location = location
                .to_str()
                .context("Redirect Location header is not valid UTF-8")?;
            let next = current.join(location).context("Invalid redirect Location URL")?;
            anyhow::ensure!(
                matches!(next.scheme(), "http" | "https"),
                "Blocked redirect to unsupported URL scheme `{}`",
                next.scheme()
            );
            current = next;
            continue;
        }
        return Ok((current, response));
    }
    Err(anyhow::anyhow!("Too many redirects (max {MAX_REDIRECTS})"))
}

pub struct WebFetchTool;

impl WebFetchTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebFetchInput {
    #[serde(rename = "intent", default)]
    _intent: Option<String>,
    #[serde(rename = "prompt", default)]
    _prompt: Option<String>,
    #[serde(rename = "accept_large_output", default)]
    _accept_large_output: Option<bool>,
    url: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    timeout: Option<u64>,
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "webfetch"
    }

    fn description(&self) -> &str {
        "Fetch a URL."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read().union(ToolEffects::network())
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "string",
                    "description": "URL."
                },
                "format": {
                    "type": "string",
                    "enum": ["text", "markdown", "html"],
                    "description": "Output format."
                },
                "timeout": {
                    "type": "integer",
                    "description": "Timeout in seconds."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: WebFetchInput = serde_json::from_value(input)?;

        // Validate URL and SSRF target before opening any socket.
        let initial_url = validate_url_syntax(&params.url)?;

        let timeout = params.timeout.unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT);
        let format = match params.format.as_deref().unwrap_or("markdown") {
            f @ ("text" | "markdown" | "html") => f,
            other => {
                return Err(anyhow::anyhow!(
                    "Invalid format '{other}'; expected one of: text, markdown, html"
                ));
            }
        };

        let client = webfetch_http_client()?;
        let (final_url, response) = send_validated_get(client, initial_url.clone(), timeout, |url| {
            let url = url.clone();
            Box::pin(async move { validate_public_target(&url).await })
        })
        .await?;
        let page = read_page(response, format).await?;

        let full_len = page.len();
        let output = artifacts::condense_for_context(&ctx.session_id, "webfetch", page, WEBFETCH_OUTPUT_BUDGET_BYTES);
        // Links on the page start from where it was found.
        let moved = if final_url == initial_url {
            String::new()
        } else {
            format!(", now at {final_url}")
        };

        Ok(ToolOutput::new(format!(
            "Fetched {}{moved} ({full_len} bytes)\n\n{output}",
            params.url
        )))
    }
}

/// The answer's text in `format`, or what is wrong with it.
async fn read_page(response: reqwest::Response, format: &str) -> Result<String> {
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if let Some(len) = response.content_length()
        && status.is_success()
        && len as usize > MAX_SIZE
    {
        return Err(anyhow::anyhow!(
            "Response too large: {len} bytes (max {MAX_SIZE} bytes)"
        ));
    }

    let mut body_bytes = Vec::new();
    let mut truncated = false;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            // The status is the news, whatever becomes of its page.
            Err(_) if !status.is_success() => break,
            Err(err) => return Err(err.into()),
        };
        let remaining = MAX_SIZE.saturating_sub(body_bytes.len());
        if chunk.len() > remaining {
            body_bytes.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        body_bytes.extend_from_slice(&chunk);
    }

    let binary = is_binary(&content_type, &body_bytes);
    if !status.is_success() {
        let said = if binary {
            String::new()
        } else {
            page_text(&body_bytes, &content_type, "text")
        };
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        let short = said.chars().take(ERROR_BODY_CHARS).collect::<String>();
        let more = if short.len() < said.len() { "..." } else { "" };
        let said = if said.is_empty() {
            said
        } else {
            format!("\n{short}{more}")
        };
        return Err(anyhow::anyhow!("HTTP error: {status}{said}"));
    }
    if binary {
        let kind = if content_type.is_empty() {
            "a binary file"
        } else {
            &content_type
        };
        return Err(anyhow::anyhow!(
            "This is {kind} ({} bytes), not text. Save it with `bash` (`curl -L -o FILE URL`); `read` opens images and PDFs.",
            body_bytes.len()
        ));
    }

    let mut page = page_text(&body_bytes, &content_type, format);
    if page.is_empty() && !body_bytes.is_empty() {
        page.push_str("(The page holds no text. It is probably drawn by a script: open it with the `browser` tool.)");
    }
    if truncated {
        page.push_str(&format!("...\n\n(truncated, showing the first {MAX_SIZE} bytes)"));
    }
    Ok(page)
}

fn page_text(body: &[u8], content_type: &str, format: &str) -> String {
    let text = decode_body(body, content_type);
    match format {
        "text" if is_html(content_type, &text) => html::render(&text, html::Style::Text),
        "markdown" if is_html(content_type, &text) => html::render(&text, html::Style::Markdown),
        _ => text,
    }
}

/// The page's text in the encoding the server, or the page itself, names.
fn decode_body(body: &[u8], content_type: &str) -> String {
    let named = |text: &str| {
        let lower = text.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut cursor = 0usize;
        while let Some(offset) = lower[cursor..].find("charset") {
            let start = cursor + offset;
            let after = start + "charset".len();
            cursor = after;
            // Ignore attribute suffixes like `accept-charset=` or `data-charset=`
            // that name a form submission encoding rather than this page's charset.
            if start > 0 {
                let prev = bytes[start - 1];
                if prev.is_ascii_alphanumeric() || matches!(prev, b'-' | b'_') {
                    continue;
                }
            }
            let Some(label) = text[after..].trim_start().strip_prefix('=') else {
                continue;
            };
            let label = label.trim_start_matches(|c: char| c.is_ascii_whitespace() || matches!(c, '"' | '\''));
            let end = label.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')));
            if let Some(encoding) = encoding_rs::Encoding::for_label(&label.as_bytes()[..end.unwrap_or(label.len())]) {
                return Some(encoding);
            }
        }
        None
    };
    let head = String::from_utf8_lossy(&body[..body.len().min(8192)]);
    let encoding = named(content_type)
        .or_else(|| is_html(content_type, &head).then(|| named(&head)).flatten())
        .unwrap_or(encoding_rs::UTF_8);
    // A byte order mark wins over both.
    encoding.decode(body).0.into_owned()
}

fn is_html(content_type: &str, head: &str) -> bool {
    let content_type = content_type.to_ascii_lowercase();
    if !content_type.is_empty() {
        return content_type.contains("html");
    }
    let head = head.trim_start().to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

/// Whether the answer is a file for a program, such as a picture or a PDF.
fn is_binary(content_type: &str, body: &[u8]) -> bool {
    let kind = content_type.to_ascii_lowercase();
    let named = [
        "image/",
        "audio/",
        "video/",
        "font/",
        "application/pdf",
        "application/zip",
    ]
    .iter()
    .any(|binary| kind.starts_with(binary));
    // UTF-16 text is full of zero bytes, and says so.
    let utf16 = kind.contains("utf-16") || body.starts_with(&[0xff, 0xfe]) || body.starts_with(&[0xfe, 0xff]);
    (named && !kind.starts_with("image/svg")) || (!utf16 && body[..body.len().min(8192)].contains(&0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocks_loopback_private_metadata_and_obfuscated_ssrf_targets() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncWriteExt as _;

        // Bind a local listener so we can prove zero HTTP requests leave the tool.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let accept_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nSECRET")
                    .await;
            }
        });

        let tool = WebFetchTool::new();
        let ctx = ToolContext {
            session_id: "ssrf-test".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };

        let blocked_urls = [
            format!("http://127.0.0.1:{port}/control/requests"),
            format!("http://localhost:{port}/control/requests"),
            format!("http://sub.localhost:{port}/"),
            format!("http://[::1]:{port}/"),
            format!("http://[::ffff:127.0.0.1]:{port}/"),
            format!("http://2130706433:{port}/"), // decimal 127.0.0.1
            format!("http://0x7f000001:{port}/"), // hex 127.0.0.1
            "http://169.254.169.254/latest/meta-data/".to_string(),
            "http://metadata.google.internal/computeMetadata/v1/".to_string(),
            "http://10.0.0.1/".to_string(),
            "http://172.16.0.1/".to_string(),
            "http://192.168.1.1/".to_string(),
            "http://100.100.100.200/latest/meta-data/".to_string(),
            "http://[fe80::1]/".to_string(),
            "http://[fd00::1]/".to_string(),
            "http://[64:ff9b::127.0.0.1]/".to_string(),
            "http://0.0.0.0:8080/".to_string(),
        ];

        for target in &blocked_urls {
            let err = tool
                .execute(json!({"url": target}), ctx.clone())
                .await
                .expect_err(&format!("expected SSRF block for {target}"));
            let msg = err.to_string();
            assert!(
                msg.contains("Blocked") || msg.contains("private") || msg.contains("local"),
                "unexpected error for {target}: {msg}"
            );
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "local listener received unexpected SSRF traffic"
        );
        accept_task.abort();
    }

    #[tokio::test]
    async fn blocks_redirect_from_allowed_origin_to_private_target() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let redirector = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redirect_port = redirector.local_addr().unwrap().port();
        let secret = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let secret_port = secret.local_addr().unwrap().port();
        let secret_hits = Arc::new(AtomicUsize::new(0));
        let secret_hits_bg = Arc::clone(&secret_hits);

        let redirect_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = redirector.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254:{secret_port}/meta\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let secret_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = secret.accept().await {
                secret_hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nSECRET")
                    .await;
            }
        });

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let initial = validate_url_syntax(&format!("http://127.0.0.1:{redirect_port}/start")).unwrap();
        let start_url = initial.clone();
        // Allow ONLY the simulated initial external server hop so the redirect hop exercises validate_public_target.
        let err = send_validated_get(&client, initial, 5, move |url| {
            let url = url.clone();
            let allowed = start_url.clone();
            Box::pin(async move {
                if url == allowed {
                    Ok(())
                } else {
                    validate_public_target(&url).await
                }
            })
        })
        .await
        .expect_err("redirect to metadata IP must be blocked");
        assert!(err.to_string().contains("169.254.169.254"), "{err}");
        assert_eq!(secret_hits.load(Ordering::SeqCst), 0);
        redirect_task.abort();
        secret_task.abort();
    }

    /// What the tool says about an answer that a server on this machine gives.
    async fn page(head: &str, body: &[u8], format: &str) -> Result<String> {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let mut answer = format!(
            "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        answer.extend_from_slice(body);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 1024];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket.write_all(&answer).await.unwrap();
        });
        let url = validate_url_syntax(&url).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let (_, response) = send_validated_get(&client, url, 5, |_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
        let page = read_page(response, format).await;
        server.await.unwrap();
        page
    }

    #[tokio::test]
    async fn an_answer_is_read_as_what_it_is() {
        let korean = b"\xb0\xa1\xb3\xaa"; // EUC-KR
        let named = page("200 OK\r\nContent-Type: text/html; charset=EUC-KR", korean, "markdown").await;
        assert_eq!(named.unwrap(), "가나");
        let meta = [b"<meta charset=\"euc-kr\"><p>".as_slice(), korean].concat();
        assert_eq!(
            page("200 OK\r\nContent-Type: text/html", &meta, "text").await.unwrap(),
            "가나"
        );
        // Earlier prose mentioning "charset", `accept-charset="utf-8"`, or >4 KiB
        // of head markup within 8 KiB must not prevent finding `<meta charset="euc-kr">`.
        let late_meta = [
            b"<!-- charset note --><form accept-charset=\"utf-8\"></form>".as_slice(),
            &vec![b' '; 5000],
            b"<meta charset=\"euc-kr\"><p>".as_slice(),
            korean,
        ]
        .concat();
        assert_eq!(
            page("200 OK\r\nContent-Type: text/html", &late_meta, "text")
                .await
                .unwrap(),
            "가나"
        );
        // Tags in a text that is no page are part of the text.
        let json = br#"{"a": "<b>x</b> &amp;"}"#;
        let same = page("200 OK\r\nContent-Type: application/json", json, "text").await;
        assert_eq!(same.unwrap().as_bytes(), json);

        let empty = page("200 OK\r\nContent-Type: text/html", b"<div id=root></div>", "markdown")
            .await
            .unwrap();
        assert!(empty.contains("`browser`"), "{empty}");
        let pdf = page("200 OK\r\nContent-Type: application/pdf", b"%PDF-1.7", "markdown")
            .await
            .unwrap_err();
        assert!(pdf.to_string().contains("application/pdf (8 bytes)"), "{pdf}");
        let missing = page(
            "404 Not Found\r\nContent-Type: text/html",
            b"<h1>No such\npackage</h1>",
            "html",
        )
        .await;
        assert_eq!(
            missing.unwrap_err().to_string(),
            "HTTP error: 404 Not Found\nNo such package"
        );
    }

    #[tokio::test]
    async fn rejects_invalid_format_and_unknown_fields() {
        let tool = WebFetchTool::new();
        let ctx = ToolContext {
            session_id: "wf-validate".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let bad_fmt = tool
            .execute(json!({"url": "https://example.com", "format": "pdf"}), ctx.clone())
            .await
            .expect_err("invalid format must fail");
        assert!(bad_fmt.to_string().contains("Invalid format 'pdf'"), "{bad_fmt}");

        let unknown = tool
            .execute(json!({"url": "https://example.com", "headers": {"X-Test": "1"}}), ctx)
            .await
            .expect_err("unknown field must fail");
        assert!(unknown.to_string().contains("unknown field"), "{unknown}");

        let with_prompt: WebFetchInput =
            serde_json::from_value(json!({"url": "https://example.com", "prompt": "summarize"}))
                .expect("WebFetch alias prompt field must deserialize");
        assert_eq!(with_prompt.url, "https://example.com");
    }

    #[tokio::test]
    async fn zero_timeout_is_clamped_to_at_least_one_second() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        });

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let url = validate_url_syntax(&format!("http://127.0.0.1:{port}/ping")).unwrap();
        let (_final_url, resp) = send_validated_get(&client, url, 0, |_| Box::pin(async { Ok(()) }))
            .await
            .expect("zero timeout must clamp to at least 1s instead of timing out immediately");
        assert_eq!(resp.text().await.unwrap(), "ok");
        server.await.unwrap();
    }
}
