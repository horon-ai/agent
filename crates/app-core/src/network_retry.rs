use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tokio::process::Command;
use tokio::time::sleep;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tokio::time::timeout;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkWaitPlan {
    pub reason: String,
    pub listener_summary: String,
}

pub fn classify_network_interruption(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut parts = Vec::new();
    let mut current = Some(error);
    while let Some(err) = current {
        let text = err.to_string().to_ascii_lowercase();
        parts.push(text);
        current = err.source();
    }
    classify_text(&parts.join(" | "))
}

pub fn classify_message(message: &str) -> Option<String> {
    classify_text(&message.to_ascii_lowercase())
}

/// Classify a provider error as a rate-limit (HTTP 429) rejection.
///
/// Kept apart from [`classify_message`] on purpose: a rate limit resolves by
/// waiting, not by waiting for connectivity, so the two paths schedule
/// different waits. The markers mirror what the provider runtimes in this
/// repository actually emit:
///
/// - the OpenAI runtime matches `429 too many requests`, `rate limit` and
///   `rate_limit` (`openai_stream_runtime.rs`), and its formatted body reads
///   `Rate limited: Too many requests. Retry after ...`;
/// - Openference bodies read `Rate limit exceeded. Too many requests per minute.`;
/// - Bedrock reports throttling as `too many requests` / `rate exceeded`;
/// - Google-style APIs answer `HTTP 429 RESOURCE_EXHAUSTED`.
pub fn classify_rate_limit(message: &str) -> Option<String> {
    let text = message.to_ascii_lowercase();
    let markers = [
        "rate limit",
        "rate_limit",
        "rate-limited",
        "too many requests",
        "resource exhausted",
        "resource_exhausted",
        "throttl",
        "rate exceeded",
    ];
    if markers.iter().any(|marker| text.contains(marker)) || contains_status_code(&text, "429") {
        return Some("the provider is rate limiting requests".to_string());
    }
    None
}

/// [`classify_rate_limit`] over an error and its sources, so a wrapped provider
/// error keeps its classification.
pub fn classify_rate_limit_error(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut parts = Vec::new();
    let mut current = Some(error);
    while let Some(err) = current {
        parts.push(err.to_string().to_ascii_lowercase());
        current = err.source();
    }
    classify_rate_limit(&parts.join(" | "))
}

/// True when `code` appears as a standalone status code, so a figure such as
/// `14290` or `4290` does not read as 429. Mirrors the rule the provider
/// failover classifier applies to its status codes.
fn contains_status_code(text: &str, code: &str) -> bool {
    let bytes = text.as_bytes();
    let code_len = code.len();
    text.match_indices(code).any(|(start, _)| {
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
        let end = start + code_len;
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        before_ok && after_ok
    })
}

/// What the retry path should do about a provider-requested `Retry-After`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryAfterDecision {
    /// Wait this long before retrying. Never exceeds the configured cap.
    Wait(Duration),
    /// No usable header: keep the existing exponential backoff.
    Backoff,
    /// The header asks for longer than the cap while autonomous failover is
    /// enabled, so switching routes is better than waiting.
    FailoverInstead,
}

/// Turn a parsed `Retry-After` value into the retry path's next move.
///
/// Clamping is exactly `min(retry_after, cap_secs)`: a header of 120 with a cap
/// of 30 waits 30 seconds, never the full 120 and never zero. A missing header,
/// an unparseable or negative one (both already surface as `None` from the
/// shared parser), and a `0` all fall back to [`RetryAfterDecision::Backoff`]:
/// a zero-length wait would turn the retry into a busy loop, and the existing
/// exponential backoff always has a positive floor. A zero cap falls back the
/// same way unless failover was chosen.
///
/// This function only decides; it never sleeps. The turn loops own the waiting.
pub fn retry_after_decision(
    retry_after: Option<Duration>,
    cap_secs: u64,
    autonomous_failover: bool,
) -> RetryAfterDecision {
    let cap = Duration::from_secs(cap_secs);
    match retry_after {
        Some(delay) if !delay.is_zero() => {
            if delay > cap && autonomous_failover {
                RetryAfterDecision::FailoverInstead
            } else if cap.is_zero() {
                RetryAfterDecision::Backoff
            } else {
                RetryAfterDecision::Wait(delay.min(cap))
            }
        }
        _ => RetryAfterDecision::Backoff,
    }
}

/// Header-level entry point: parse `Retry-After` with the shared parser in
/// `horon-agent-provider-core` and decide.
///
/// The shared parser caps a header at `MAX_RETRY_AFTER` (60 seconds) before the
/// value reaches this function, so a header above 60 seconds is
/// indistinguishable from 60 here. A configured cap above 60 therefore cannot
/// be exceeded by a header; only the body-derived hint keeps its longer wait.
pub fn retry_after_decision_from_headers(
    headers: &reqwest::header::HeaderMap,
    cap_secs: u64,
    autonomous_failover: bool,
) -> RetryAfterDecision {
    let retry_after = horon_agent_provider_core::retry_after::retry_after(headers).map(|hint| hint.remaining());
    retry_after_decision(retry_after, cap_secs, autonomous_failover)
}

fn classify_text(text: &str) -> Option<String> {
    let network_markers = [
        "connection reset",
        "connection aborted",
        "connection refused",
        "broken pipe",
        "network is unreachable",
        "network unreachable",
        "host is down",
        "no route to host",
        "not connected",
        // TLS-level drops. rustls reports an abrupt close as "peer closed
        // connection without sending TLS close_notify" (its docs URL spells
        // it "unexpected-eof", which the plain "unexpected eof" marker below
        // does not match).
        "close_notify",
        "peer closed connection",
        "tls handshake eof",
        // reqwest/hyper wrap connect-phase failures as "client error
        // (Connect)" and connection-level faults as "connection error: ...".
        "client error (connect)",
        "connection error",
        "dns error",
        "failed to lookup address",
        "temporary failure in name resolution",
        "name or service not known",
        "could not resolve host",
        "couldn't resolve host",
        "host is unreachable",
        "operation timed out",
        "timed out",
        "timeout",
        "error trying to connect",
        "connection closed before message completed",
        "unexpected eof",
        "end of file before message completed",
    ];
    if network_markers.iter().any(|marker| text.contains(marker)) {
        return Some("the network connection appears to have dropped".to_string());
    }
    None
}

pub fn wait_plan() -> NetworkWaitPlan {
    #[cfg(target_os = "linux")]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary:
                "listening for Linux netlink changes via `ip monitor`; also verifying with reconnect probes".to_string(),
        }
    }
    #[cfg(target_os = "macos")]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary:
                "listening for macOS route/interface changes via `route -n monitor`; also verifying with reconnect probes"
                    .to_string(),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary: "waiting with lightweight reconnect probes".to_string(),
        }
    }
}

pub async fn wait_until_probably_online() {
    let mut delay = Duration::from_secs(1);
    loop {
        if probe_connectivity().await {
            return;
        }
        wait_for_platform_change_or_delay(delay).await;
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

pub async fn is_probably_online() -> bool {
    probe_connectivity().await
}

async fn probe_connectivity() -> bool {
    let client = horon_agent_provider_core::shared_http_client();
    let request = client
        .head("https://www.gstatic.com/generate_204")
        .timeout(Duration::from_secs(5));
    matches!(request.send().await, Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 204)
}

async fn wait_for_platform_change_or_delay(delay: Duration) {
    #[cfg(target_os = "linux")]
    {
        if command_exists("ip").await {
            let fut = wait_for_command_output("ip", &["monitor", "link", "address", "route"]);
            let _ = timeout(delay, fut).await;
            return;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if command_exists("route").await {
            let fut = wait_for_command_output("route", &["-n", "monitor"]);
            let _ = timeout(delay, fut).await;
            return;
        }
    }
    sleep(delay).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn command_exists(command: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {} >/dev/null 2>&1", shell_escape(command)))
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn shell_escape(value: &str) -> String {
    value.replace('\'', "'\\''")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn wait_for_command_output(command: &str, args: &[&str]) {
    let mut command_builder = Command::new(command);
    command_builder
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = match command_builder.spawn() {
        Ok(child) => child,
        Err(_) => return,
    };
    if let Some(mut stdout) = child.stdout.take() {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 1];
        let _ = stdout.read(&mut buf).await;
    }
    let _ = child.kill().await;
}
