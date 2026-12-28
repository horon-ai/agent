fn custom_config() -> CustomWebSearchConfig {
    CustomWebSearchConfig {
        endpoint: "https://example.test/search?keep=yes&q=old".into(),
        count_param: Some("count".into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn custom_local_http_and_redirect_safety() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for redirect in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            loop {
                let mut buffer = [0; 1024];
                let n = stream.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                received.extend_from_slice(&buffer[..n]);
                if received.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8(received).unwrap();
            assert!(request.starts_with("GET /search?token=secret&count=2&q=rust+%26+json HTTP/1.1"));
            assert!(request.to_ascii_lowercase().contains("authorization: bearer secret"));
            let body = r#"{"results":[{"title":"Rust","url":"https://rust.test","snippet":"JSON"}]}"#;
            let response = if redirect {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{address}/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            stream.write_all(response.as_bytes()).await.unwrap();
            if redirect {
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept())
                        .await
                        .is_err()
                );
            }
        });
        let mut config = custom_config();
        config.endpoint = format!("http://{address}/search?token=secret");
        config.headers.insert("Authorization".into(), "Bearer secret".into());
        let result = search_custom(&config, "rust & json", 2).await;
        if redirect {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("302"));
            assert!(!error.contains("secret"));
        } else {
            let results = result.unwrap();
            assert_eq!(results[0].title, "Rust");
            assert_eq!(results[0].snippet, "JSON");
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn custom_transport_and_json_errors_hide_url_secrets() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = custom_config();
    config.endpoint = format!("http://{address}/secret-path?token=credential-sentinel");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        assert!(stream.read(&mut bytes).await.unwrap() > 0);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 19\r\nConnection: close\r\n\r\ncredential-sentinel")
            .await
            .unwrap();
    });
    let error = format!("{:#}", search_custom(&config, "private-query", 1).await.unwrap_err());
    assert!(!error.contains("credential-sentinel"));
    assert!(!error.contains("secret-path"));
    assert!(!error.contains("private-query"));
    server.await.unwrap();
    let error = format!("{:#}", search_custom(&config, "private-query", 1).await.unwrap_err());
    assert!(!error.contains("credential-sentinel"));
    assert!(!error.contains("secret-path"));
    assert!(!error.contains("private-query"));
}

#[tokio::test]
async fn search_custom_clamps_zero_count_to_one() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        loop {
            let mut buffer = [0; 1024];
            let n = stream.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            received.extend_from_slice(&buffer[..n]);
            if received.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let request = String::from_utf8(received).unwrap();
        assert!(
            request.starts_with("GET /search?count=1&q=horon HTTP/1.1"),
            "zero count must clamp to 1, got: {request}"
        );
        let body = r#"{"results":[{"title":"Horon","url":"https://horon.ai","snippet":"Agent"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    });

    let mut config = custom_config();
    config.endpoint = format!("http://{address}/search");
    let results = search_custom(&config, "horon", 0).await.unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "Horon");
    server.await.unwrap();
}

use super::*;

#[test]
fn results_keep_their_own_site_and_snippet() {
    let block = |url: &str| format!(r#"<li class="b_algo"><h2><a href="{url}">T</a></h2></li>"#);
    let bing = [block("https://www.climbing.com/gear"), block("https://www.bing.com/ad")].concat();
    let urls = parse_bing_html_results(&bing, 8)
        .into_iter()
        .map(|found| found.url)
        .collect::<Vec<_>>();
    assert_eq!(urls, ["https://www.climbing.com/gear"]);

    let ddg = r#"<a class="result__a" href="https://a.example/?q=1&amp;lang=ko">A</a>
        <a class="result__a" href="https://b.example/">B</a><a class="result__snippet" href="x">About B</a>"#;
    let parsed_ddg = parse_ddg_results(ddg, 8);
    assert_eq!(parsed_ddg[0].url, "https://a.example/?q=1&lang=ko");
    let snippets = parsed_ddg.into_iter().map(|found| found.snippet).collect::<Vec<_>>();
    assert_eq!(snippets, ["", "About B"]);

    let json = r#"{"results":[{"title":null,"url":"https://a.example","content":null},{"title":"no address"}]}"#;
    let found = parse_searxng_results(serde_json::from_str(json).unwrap(), 8);
    assert_eq!((found.len(), found[0].title.as_str()), (1, "https://a.example"));
}

#[test]
fn an_answer_names_the_engines_that_failed() {
    let failed = || (WebSearchEngine::Searxng, Some(anyhow::anyhow!("status 500")));
    let refused = nothing_found("q", &[failed()]).unwrap_err().to_string();
    assert!(refused.contains("- searxng: status 500"), "{refused}");
    let empty = nothing_found("q", &[failed(), (WebSearchEngine::Bing, None)]).unwrap();
    assert!(empty.contains("- searxng: status 500\n- bing: no results"), "{empty}");

    let long = SearchResult {
        title: "Vec<T>".into(),
        url: "https://a.example".into(),
        snippet: "one\n<em>two</em> ".repeat(1000),
    };
    let shown = show_results("q", WebSearchEngine::Bing, &[long], &[failed()]);
    assert!(shown.contains("(From bing, after:\n- searxng: status 500)"), "{shown}");
    assert!(
        shown.contains("1. **Vec<T>**") && shown.contains("one two one") && shown.len() < 900,
        "{shown}"
    );
}
