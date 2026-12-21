use super::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// These tests serve real HTTP on ephemeral 127.0.0.1 sockets. No mocked client,
// copied OAuth implementation, external provider, browser executable or secrets.
struct Sandbox {
    _lock: std::sync::MutexGuard<'static, ()>,
    temp: tempfile::TempDir,
    saved: Option<std::ffi::OsString>,
}

impl Sandbox {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().unwrap();
        let saved = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", temp.path());
        Self {
            _lock: lock,
            temp,
            saved,
        }
    }

    fn path(&self) -> PathBuf {
        self.temp.path().join(STORE_FILE)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(value) = &self.saved {
            crate::env::set_var("HORON_HOME", value);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
    }
}

#[derive(Clone, Default)]
struct Options {
    no_challenge: bool,
    oidc_append_only: bool,
    wrong_resource: bool,
    wrong_issuer: bool,
    plain_pkce: bool,
    metadata_redirect: bool,
    token_redirect: bool,
    token_error: bool,
    invalid_token: bool,
    no_new_refresh_token: bool,
    same_access_token: bool,
    no_metadata: bool,
    delay_refresh: bool,
    metadata_trailing_slash: bool,
}

#[derive(Default)]
struct State {
    requests: Vec<(String, String, String)>,
    registration_redirect: Option<String>,
    challenge: Option<String>,
    authorization_state: Option<String>,
    refresh_count: usize,
    code_exchanges: usize,
    accepted_refresh: String,
}

struct Fixture {
    origin: String,
    state: Arc<Mutex<State>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(options: Options) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            accepted_refresh: "refresh-0".to_string(),
            ..Default::default()
        }));
        let shared = state.clone();
        let base = origin.clone();
        let server = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let shared = shared.clone();
                        let base = base.clone();
                        let options = options.clone();
                        connections.spawn(async move {
                            serve(stream, &base, shared, options).await;
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => (),
                }
            }
        });
        Self { origin, state, server }
    }

    fn resource(&self) -> String {
        format!("{}/mcp", self.origin)
    }

    fn entry(&self, expired: bool) -> StoredOAuth {
        StoredOAuth {
            client_id: "test-public-client".into(),
            token_endpoint: format!("{}/token", self.origin),
            access_token: Some("access-0".into()),
            refresh_token: Some("refresh-0".into()),
            expires_at: Some(now_secs() + if expired { -100 } else { 3600 }),
            resource: Some(self.resource()),
            ..Default::default()
        }
    }

    fn seed(&self, expired: bool) {
        seed(&self.resource(), self.entry(expired));
    }
}

fn seed(resource: &str, entry: StoredOAuth) {
    let path = store_path().unwrap();
    let _held = Held::try_take(open_store_lock(&path).unwrap())
        .map_err(|(error, _)| error)
        .unwrap();
    let mut store = load_store_at(&path).unwrap();
    let key = canonical_resource(resource);
    store.servers.insert(key.clone(), entry);
    advance_generation(&mut store, &key).unwrap();
    save_store_at(&path, &store).unwrap();
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String, String, String)> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        let count = stream.read(&mut chunk).await.ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() > MAX_JSON_BYTES {
            return None;
        }
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let header = String::from_utf8(bytes[..end].to_vec()).ok()?;
    let mut parts = header.lines().next()?.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let length = header
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    if length > MAX_JSON_BYTES {
        return None;
    }
    while bytes.len() < end + length {
        let count = stream.read(&mut chunk).await.ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let body = String::from_utf8(bytes[end..end + length].to_vec()).ok()?;
    Some((method, target, header, body))
}

async fn serve(mut stream: tokio::net::TcpStream, origin: &str, shared: Arc<Mutex<State>>, options: Options) {
    let Some((method, target, headers, body)) = read_request(&mut stream).await else {
        return;
    };
    let response = {
        let mut state = shared.lock().unwrap();
        state.requests.push((method.clone(), target.clone(), body.clone()));
        route(origin, &method, &target, &headers, &body, &mut state, &options)
    };
    if options.delay_refresh && method == "POST" && target == "/token" && body.contains("grant_type=refresh_token") {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn response(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
}

fn json_response(value: Value) -> String {
    response("200 OK", "", &value.to_string())
}

fn route(
    origin: &str,
    method: &str,
    target: &str,
    headers: &str,
    body: &str,
    state: &mut State,
    options: &Options,
) -> String {
    let url = url::Url::parse(&format!("{origin}{target}")).unwrap();
    let path = url.path();
    let resource = if options.metadata_trailing_slash {
        format!("{origin}/mcp/")
    } else {
        format!("{origin}/mcp")
    };
    let issuer = format!("{origin}/tenant");
    if path == "/mcp" && method == "POST" {
        if state.refresh_count > 0 && headers.contains(&format!("Bearer access-{}", state.refresh_count)) {
            return json_response(json!({"jsonrpc":"2.0", "id":1, "result":{}}));
        }
        let challenge = if options.no_challenge {
            String::new()
        } else {
            format!(
                "WWW-Authenticate: Basic realm=\"ignored\"\r\nWWW-Authenticate: Bearer realm=\"a,b\", resource_metadata = \"{origin}/resource\", scope=\"read\"\r\n"
            )
        };
        return response("401 Unauthorized", &challenge, "{}");
    }
    if path == "/resource" || path == "/.well-known/oauth-protected-resource" {
        if options.no_metadata {
            return response("404 Not Found", "", "{}");
        }
        if options.metadata_redirect {
            return response("302 Found", &format!("Location: {origin}/credential-sink\r\n"), "{}");
        }
        return json_response(json!({
            "resource": if options.wrong_resource { "https://other.example/mcp".to_string() } else { resource },
            "authorization_servers": [issuer],
            "scopes_supported": ["metadata-scope"],
        }));
    }
    if path == "/.well-known/oauth-authorization-server/tenant"
        || path == "/.well-known/openid-configuration/tenant"
        || path == "/tenant/.well-known/openid-configuration"
    {
        if options.oidc_append_only && path != "/tenant/.well-known/openid-configuration" {
            return response("404 Not Found", "", "{}");
        }
        return json_response(json!({
            "issuer": if options.wrong_issuer { format!("{origin}/attacker") } else { issuer },
            "authorization_endpoint": format!("{origin}/authorize"),
            "token_endpoint": format!("{origin}/token"),
            "registration_endpoint": format!("{origin}/register"),
            "scopes_supported": ["excessive-global-scope"],
            "code_challenge_methods_supported": [if options.plain_pkce { "plain" } else { "S256" }],
            "authorization_response_iss_parameter_supported": true,
            "token_endpoint_auth_methods_supported": ["none"],
        }));
    }
    if path == "/register" && method == "POST" {
        let value: Value = serde_json::from_str(body).unwrap();
        assert_eq!(value["token_endpoint_auth_method"], "none");
        assert_eq!(value["grant_types"], json!(["authorization_code", "refresh_token"]));
        state.registration_redirect = value["redirect_uris"][0].as_str().map(str::to_owned);
        return json_response(json!({"client_id":"test-public-client", "token_endpoint_auth_method":"none"}));
    }
    if path == "/authorize" && method == "GET" {
        let values: BTreeMap<_, _> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(values.get("client_id").unwrap(), "test-public-client");
        assert_eq!(values.get("response_type").unwrap(), "code");
        assert_eq!(values.get("code_challenge_method").unwrap(), "S256");
        assert_eq!(values.get("resource").unwrap(), &resource);
        assert_eq!(values.get("redirect_uri"), state.registration_redirect.as_ref());
        state.challenge = values.get("code_challenge").cloned();
        state.authorization_state = values.get("state").cloned();
        let mut callback = url::Url::parse(values.get("redirect_uri").unwrap()).unwrap();
        callback
            .query_pairs_mut()
            .append_pair("code", "one-time-auth-code")
            .append_pair("state", values.get("state").unwrap())
            .append_pair("iss", &issuer);
        return response("303 See Other", &format!("Location: {callback}\r\n"), "{}");
    }
    if path == "/token" && method == "POST" {
        if options.token_redirect {
            return response(
                "307 Temporary Redirect",
                &format!("Location: {origin}/credential-sink?secret=REFLECTED-SECRET\r\n"),
                "REFLECTED-SECRET",
            );
        }
        if options.token_error {
            return response(
                "400 Bad Request",
                "",
                "{\"error_description\":\"REFLECTED-SECRET refresh-0 client-secret\"}",
            );
        }
        if options.invalid_token {
            return json_response(json!({"access_token":"REFLECTED-SECRET", "token_type":"unexpected"}));
        }
        let values: BTreeMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(values.get("resource").unwrap(), &resource);
        assert_eq!(values.get("client_id").unwrap(), "test-public-client");
        if values.get("grant_type").map(String::as_str) == Some("authorization_code") {
            assert_eq!(values.get("code").unwrap(), "one-time-auth-code");
            assert_eq!(values.get("redirect_uri"), state.registration_redirect.as_ref());
            let verifier = values.get("code_verifier").unwrap();
            assert_eq!(
                Some(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))),
                state.challenge
            );
            state.code_exchanges += 1;
            return json_response(
                json!({"access_token":"access-0", "refresh_token":"refresh-0", "token_type":"Bearer", "expires_in":3600, "scope":"read"}),
            );
        }
        assert_eq!(values.get("grant_type").unwrap(), "refresh_token");
        assert_eq!(values.get("refresh_token").unwrap(), &state.accepted_refresh);
        state.refresh_count += 1;
        let number = state.refresh_count;
        let access = if options.same_access_token {
            "access-0".to_string()
        } else {
            format!("access-{number}")
        };
        let mut token = json!({"access_token":access, "token_type":"bearer", "expires_in":3600});
        if !options.no_new_refresh_token {
            state.accepted_refresh = format!("refresh-{number}");
            token["refresh_token"] = json!(state.accepted_refresh);
        }
        return json_response(token);
    }
    if path == "/credential-sink" {
        panic!("OAuth followed a redirect with credentials");
    }
    response("404 Not Found", "", "{}")
}

async fn browser_login(auth_url: String, inject_bad_callbacks: bool) -> Result<()> {
    let url = url::Url::parse(&auth_url)?;
    let query: BTreeMap<_, _> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let callback = url::Url::parse(query.get("redirect_uri").unwrap())?;
    let client = http()?;
    if inject_bad_callbacks {
        let state = query.get("state").unwrap();
        for target in [
            "/callback?error=REFLECTED-SECRET&state=wrong".to_string(),
            format!("/callback?code=bad&state={state}&state=duplicate"),
            format!("/not-callback?code=bad&state={state}"),
            "/callback?code=bad".to_string(),
        ] {
            let mut bad = callback.clone();
            bad.set_path(target.split('?').next().unwrap());
            bad.set_query(target.split_once('?').map(|(_, query)| query));
            assert_eq!(client.get(bad).send().await?.status(), reqwest::StatusCode::BAD_REQUEST);
        }
        let mut bad = callback.clone();
        bad.query_pairs_mut()
            .append_pair("state", state)
            .append_pair("code", "bad");
        assert_eq!(
            client.post(bad).send().await?.status(),
            reqwest::StatusCode::BAD_REQUEST
        );
    }
    let authorization = client.get(auth_url).send().await?;
    assert_eq!(authorization.status(), reqwest::StatusCode::SEE_OTHER);
    let location = authorization
        .headers()
        .get(reqwest::header::LOCATION)
        .unwrap()
        .to_str()?;
    assert_eq!(client.get(location).send().await?.status(), reqwest::StatusCode::OK);
    Ok(())
}

async fn do_login(fixture: &Fixture, inject_bad_callbacks: bool) -> Result<()> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let resource = fixture.resource();
    let login = login(&resource, BrowserPreference::Print, move |auth_url| {
        let auth_url = auth_url.to_string();
        tokio::spawn(async move {
            let _ = sender.send(browser_login(auth_url, inject_bad_callbacks).await);
        });
    });
    tokio::time::timeout(Duration::from_secs(10), login).await??;
    receiver.await??;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn localhost_full_login_pkce_callback_401_refresh_rotation_and_logout() {
    let sandbox = Sandbox::new();
    let fixture = Fixture::new(Options::default()).await;
    do_login(&fixture, true).await.unwrap();
    assert_eq!(fixture.state.lock().unwrap().code_exchanges, 1);
    let resource = fixture.resource();
    assert!(status(&resource).unwrap().logged_in);
    assert_eq!(access_token(&resource).await.unwrap().as_deref(), Some("access-0"));
    let rejected = http()
        .expect("loopback OAuth HTTP client")
        .post(&resource)
        .bearer_auth("access-0")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), reqwest::StatusCode::UNAUTHORIZED);
    let (left, right) = tokio::join!(
        token_after_unauthorized(&resource, Some("access-0")),
        token_after_unauthorized(&resource, Some("access-0")),
    );
    assert_eq!(left.unwrap().as_deref(), Some("access-1"));
    assert_eq!(right.unwrap().as_deref(), Some("access-1"));
    assert_eq!(
        fixture.state.lock().unwrap().refresh_count,
        1,
        "401 must force exactly one refresh despite future expiry"
    );
    assert_eq!(stored(&resource).unwrap().refresh_token.as_deref(), Some("refresh-1"));
    assert_eq!(
        http()
            .expect("loopback OAuth HTTP client")
            .post(&resource)
            .bearer_auth("access-1")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::OK
    );
    let mut entry = stored(&resource).unwrap();
    entry.expires_at = Some(now_secs() - 100);
    seed(&resource, entry);
    assert_eq!(access_token(&resource).await.unwrap().as_deref(), Some("access-2"));
    assert_eq!(fixture.state.lock().unwrap().refresh_count, 2);
    assert_eq!(stored(&resource).unwrap().refresh_token.as_deref(), Some("refresh-2"));
    assert!(logout(&resource).unwrap());
    assert!(!logout(&resource).unwrap());
    assert_eq!(access_token(&resource).await.unwrap(), None);
    assert!(!status(&resource).unwrap().logged_in);
    let bytes = std::fs::read_to_string(sandbox.path()).unwrap();
    assert!(!bytes.contains("access-"));
    assert!(!bytes.contains("refresh-"));
    assert!(!sandbox.path().with_extension("bak").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [sandbox.path(), sandbox.path().with_extension("lock")] {
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(
            std::fs::metadata(sandbox.temp.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn localhost_redirects_and_provider_errors_do_not_leak_credentials() {
    let _sandbox = Sandbox::new();
    let fixture = Fixture::new(Options {
        metadata_redirect: true,
        ..Default::default()
    })
    .await;
    assert!(discover(&fixture.resource()).await.is_err());
    assert!(
        !fixture
            .state
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|(_, target, _)| target.starts_with("/credential-sink"))
    );
    for options in [
        Options {
            token_redirect: true,
            ..Default::default()
        },
        Options {
            token_error: true,
            ..Default::default()
        },
        Options {
            invalid_token: true,
            ..Default::default()
        },
    ] {
        let fixture = Fixture::new(options).await;
        fixture.seed(false);
        let error = token_after_unauthorized(&fixture.resource(), Some("access-0"))
            .await
            .unwrap_err();
        let text = format!("{error:#}");
        for secret in ["REFLECTED-SECRET", "refresh-0", "client-secret"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert_eq!(
            stored(&fixture.resource()).unwrap().access_token.as_deref(),
            Some("access-0")
        );
        assert!(
            !fixture
                .state
                .lock()
                .unwrap()
                .requests
                .iter()
                .any(|(_, target, _)| target.starts_with("/credential-sink"))
        );
    }
}

/// A process started by another thread holds a copy of the lock file until it
/// runs its own program. A released lock must be free all the same.
#[test]
fn a_released_lock_is_free_while_a_copy_of_its_file_is_open() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("oauth.json");
    let file = open_store_lock(&path).unwrap();
    let copy = file.try_clone().unwrap();
    drop(Held::try_take(file).map_err(|(error, _)| error).unwrap());
    assert!(Held::try_take(open_store_lock(&path).unwrap()).is_ok());
    drop(copy);
}
