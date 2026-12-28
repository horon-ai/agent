//! The TLS configuration every `reqwest` client in this crate is built with, and
//! whether a request goes through the proxy.

use std::sync::OnceLock;
use std::time::Duration;

/// Give `builder` the process-wide platform TLS configuration.
///
/// The trust set and protocol list live in the platform adapter. A client built
/// without this configuration has no trusted roots at all, which is what keeps
/// an accidental plain builder from reaching the network.
pub fn with_platform_tls(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder.use_preconfigured_tls(horon_agent_platform::tls_client_config().as_ref().clone())
}

/// A client for requests to `url`: the platform TLS configuration, and no proxy
/// when `url` is on this machine.
pub fn client_builder(url: &str) -> reqwest::ClientBuilder {
    let builder = with_platform_tls(reqwest::Client::builder());
    if is_this_machine(url) {
        builder.no_proxy()
    } else {
        builder
    }
}

/// Shared HTTP client for all generic provider requests, so every caller uses one connection pool.
/// Provider-specific transports may override the User-Agent on individual requests when they
/// intentionally need to match an official client.
pub fn shared_http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| provider_client(|builder| builder)).clone()
}

/// [`shared_http_client`] for a provider at `base_url`. One on this machine is reached without
/// the proxy that the environment names for the network.
pub fn shared_http_client_for(base_url: &str) -> reqwest::Client {
    if !is_this_machine(base_url) {
        return shared_http_client();
    }
    static DIRECT: OnceLock<reqwest::Client> = OnceLock::new();
    DIRECT
        .get_or_init(|| provider_client(reqwest::ClientBuilder::no_proxy))
        .clone()
}

fn provider_client(route: fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder) -> reqwest::Client {
    let builder = || route(with_platform_tls(reqwest::Client::builder())).user_agent(crate::HORON_AGENT_USER_AGENT);
    builder()
        .connect_timeout(Duration::from_secs(15))
        .tcp_keepalive(Some(Duration::from_secs(30)))
        // Proactively detect half-dead pooled HTTP/2 connections before we
        // reuse them. Without keepalive pings, a stale multiplexed connection
        // (common behind NAT/VPN/proxy or flaky Wi-Fi) surfaces as
        // "http2 error: stream error received: unspecific protocol error".
        // Pinging while idle lets reqwest drop the connection instead.
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_timeout(Duration::from_secs(15))
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .build()
        .unwrap_or_else(|err| {
            eprintln!("horon-agent: failed to build shared provider HTTP client: {err}");
            builder().build().unwrap_or_else(|fallback_err| {
                eprintln!("horon-agent: failed to build fallback provider HTTP client: {fallback_err}");
                fallback_client()
            })
        })
}

/// The variable that sends a request to `url` through a proxy, read with `var`.
/// A failed connection says nothing about the proxy, whose address it is about.
pub fn proxy_variable(url: &str, var: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return None;
    };
    if is_this_machine(url) {
        return None;
    }
    let host = parsed.host_str()?.trim_matches(['[', ']']);
    let first_present = |primary: &'static str, secondary: &'static str| -> Option<(&'static str, String)> {
        var(primary)
            .map(|value| (primary, value))
            .or_else(|| var(secondary).map(|value| (secondary, value)))
    };
    if let Some((_, no_proxy)) = first_present("NO_PROXY", "no_proxy")
        && no_proxy_matches(host, &no_proxy)
    {
        return None;
    }
    let scheme_pair = match parsed.scheme() {
        "https" => ("HTTPS_PROXY", "https_proxy"),
        "http" => ("HTTP_PROXY", "http_proxy"),
        _ => return None,
    };
    for (primary, secondary) in [scheme_pair, ("ALL_PROXY", "all_proxy")] {
        if let Some((name, value)) = first_present(primary, secondary)
            && is_valid_proxy_uri(&value)
        {
            return Some(name);
        }
    }
    None
}

fn is_valid_proxy_uri(value: &str) -> bool {
    if value.is_empty() || value != value.trim() {
        return false;
    }
    let (address, explicit_scheme) = if value.contains("://") {
        (value.to_string(), true)
    } else {
        (format!("http://{value}"), false)
    };
    let Ok(parsed) = reqwest::Url::parse(&address) else {
        return false;
    };
    if parsed.host_str().is_none() {
        return false;
    }
    if explicit_scheme {
        matches!(
            parsed.scheme(),
            "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
        )
    } else {
        true
    }
}

fn no_proxy_matches(host: &str, no_proxy: &str) -> bool {
    let host_ip = host.parse::<std::net::IpAddr>();
    for raw in no_proxy.split(',') {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        if let Some((addr_str, prefix_str)) = entry.split_once('/') {
            if let Ok(ip) = host_ip
                && cidr_matches(addr_str, prefix_str, ip)
            {
                return true;
            }
            continue;
        }
        let target = strip_no_proxy_port(entry);
        if let Ok(ip) = host_ip {
            if let Ok(entry_ip) = target.parse::<std::net::IpAddr>()
                && entry_ip == ip
            {
                return true;
            }
            continue;
        }
        let domain = target.trim_start_matches('.');
        if domain.is_empty() {
            continue;
        }
        if host.eq_ignore_ascii_case(domain)
            || (host.len() > domain.len()
                && host[host.len() - domain.len()..].eq_ignore_ascii_case(domain)
                && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
        {
            return true;
        }
    }
    false
}

fn strip_no_proxy_port(entry: &str) -> &str {
    if let Some(rest) = entry.strip_prefix('[') {
        if let Some((inside, _)) = rest.split_once(']') {
            return inside;
        }
        return entry.trim_matches(['[', ']']);
    }
    if entry.bytes().filter(|byte| *byte == b':').count() == 1
        && let Some((host, port)) = entry.split_once(':')
        && !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return host;
    }
    entry
}

fn cidr_matches(addr_str: &str, prefix_str: &str, host_ip: std::net::IpAddr) -> bool {
    let Ok(net_ip) = addr_str.trim_matches(['[', ']']).parse::<std::net::IpAddr>() else {
        return false;
    };
    let Ok(prefix) = prefix_str.parse::<u32>() else {
        return false;
    };
    match (net_ip, host_ip) {
        (std::net::IpAddr::V4(net), std::net::IpAddr::V4(ip)) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX.checked_shl(32 - prefix).unwrap_or(0)
            };
            (u32::from(net) & mask) == (u32::from(ip) & mask)
        }
        (std::net::IpAddr::V6(net), std::net::IpAddr::V6(ip)) if prefix <= 128 => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX.checked_shl(128 - prefix).unwrap_or(0)
            };
            (u128::from(net) & mask) == (u128::from(ip) & mask)
        }
        _ => false,
    }
}

/// Whether `url` names this machine. The proxy of a company network cannot reach
/// a model server that runs here, so its variables do not apply to one.
pub fn is_this_machine(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    let name = host.strip_suffix('.').unwrap_or(host);
    name.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Load the trusted roots beside the rest of the startup when `base_url` is
/// one that will be reached over TLS.
///
/// A plain HTTP endpoint (a local model server, a gateway on this machine)
/// never checks a certificate, so nothing is loaded for it.
pub fn prepare_for(base_url: &str) {
    let scheme = base_url.trim_start().get(..8);
    if scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) {
        horon_agent_platform::prepare_tls_roots();
    }
}

/// Last-resort client: the same TLS configuration and no other settings.
///
/// Only a builder setting can fail a client, never the TLS configuration, so
/// this build has nothing left to reject. Should it fail anyway, the default
/// client trusts no root at all and therefore refuses every HTTPS request
/// instead of accepting one it cannot verify.
fn fallback_client() -> reqwest::Client {
    match with_platform_tls(reqwest::Client::builder()).build() {
        Ok(client) => client,
        Err(err) => {
            eprintln!("horon-agent: cannot build an HTTP client with the platform TLS configuration: {err}");
            // Fail closed: the default client trusts no root, so every HTTPS
            // request is refused instead of being sent unverified.
            reqwest::Client::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_this_machine, proxy_variable};

    #[test]
    fn a_failed_connection_can_name_the_proxy_it_went_through() {
        let with = |url: &str, set: &[(&str, &str)]| {
            proxy_variable(url, |name| {
                set.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        let proxy = ("HTTPS_PROXY", "http://proxy:8080");
        let http_proxy = ("HTTP_PROXY", "http://proxy:8080");
        let api = "https://api.example.com/v1";
        assert_eq!(with(api, &[proxy]), Some("HTTPS_PROXY"));
        assert_eq!(with(api, &[("all_proxy", "http://proxy:8080")]), Some("all_proxy"));
        assert_eq!(with(api, &[proxy, ("NO_PROXY", "ample.com")]), Some("HTTPS_PROXY"));
        assert_eq!(with(api, &[("https_proxy", "proxy:8080")]), Some("https_proxy"));
        assert_eq!(with(api, &[("HTTPS_PROXY", "no address")]), None);
        assert_eq!(with(api, &[]), None);
        assert_eq!(with(api, &[http_proxy]), None);
        assert_eq!(with(api, &[proxy, ("no_proxy", "internal, .example.com")]), None);
        assert_eq!(with(api, &[proxy, ("NO_PROXY", "*")]), None);
        assert_eq!(with("https://localhost:8443", &[proxy]), None);

        // Trailing empty segment next to `*.corp.internal` must not suppress proxy hints for other hosts.
        assert_eq!(
            with(api, &[proxy, ("NO_PROXY", "*.corp.internal,")]),
            Some("HTTPS_PROXY")
        );
        // hyper-util does not treat `*.example.com` as a wildcard; reqwest still proxies it.
        assert_eq!(with(api, &[proxy, ("NO_PROXY", "*.example.com")]), Some("HTTPS_PROXY"));
        // Empty uppercase var overrides inherited lowercase var; invalid/empty HTTPS_PROXY falls back to ALL_PROXY.
        assert_eq!(
            with(api, &[("HTTPS_PROXY", ""), ("https_proxy", "http://proxy:8080")]),
            None
        );
        assert_eq!(
            with(api, &[proxy, ("NO_PROXY", ""), ("no_proxy", "*")]),
            Some("HTTPS_PROXY")
        );
        assert_eq!(
            with(api, &[("HTTPS_PROXY", "not a url"), ("ALL_PROXY", "http://proxy:8080")]),
            Some("ALL_PROXY")
        );
        // Unsupported schemes and leading/trailing whitespace are ignored by hyper-util.
        assert_eq!(with(api, &[("HTTPS_PROXY", "ftp://proxy:8080")]), None);
        assert_eq!(with(api, &[("HTTPS_PROXY", " http://proxy:8080 ")]), None);
        assert_eq!(with("ftp://files.example.com/a", &[http_proxy]), None);

        // CIDR and IPv6 NO_PROXY entries match without suffix false positives on IPv4.
        assert_eq!(
            with("http://10.20.30.40:8000/v1", &[http_proxy, ("NO_PROXY", "10.0.0.0/8")]),
            None
        );
        assert_eq!(
            with("http://[fd00::1]:8000/v1", &[http_proxy, ("NO_PROXY", "fd00::1")]),
            None
        );
        assert_eq!(
            with("http://[fd00::1]:8000/v1", &[http_proxy, ("NO_PROXY", "fd00::/8")]),
            None
        );
        assert_eq!(
            with("http://192.168.1.10:8000/v1", &[http_proxy, ("NO_PROXY", "1.10")]),
            Some("HTTP_PROXY")
        );
    }

    #[test]
    fn only_this_machine_goes_without_the_proxy() {
        for url in [
            "http://localhost:11434/v1",
            "http://localhost.:11434/v1",
            "http://127.0.0.1:1234",
            "http://127.0.0.2:1234",
            "http://[::1]:8080/v1",
            "HTTP://LOCALHOST",
        ] {
            assert!(is_this_machine(url), "{url}");
        }
        for url in [
            "http://0.0.0.0:11434/v1",
            "http://192.168.0.7:11434/v1",
            "https://localhost.example.com",
            "https://api.example.com",
            "",
            "11434",
        ] {
            assert!(!is_this_machine(url), "{url}");
        }
    }
}
