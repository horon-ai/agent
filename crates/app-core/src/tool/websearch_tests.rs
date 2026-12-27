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
