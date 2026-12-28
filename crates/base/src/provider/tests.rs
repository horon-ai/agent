use super::*;

fn with_clean_provider_test_env<T>(f: impl FnOnce() -> T) -> T {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("HORON_HOME");
    let mut profile_env_keys = vec![
        "OPENROUTER_API_KEY",
        "DEEPSEEK_API_KEY",
        "KIMI_API_KEY",
        "HORON_AGENT_OPENROUTER_API_BASE",
        "HORON_AGENT_OPENROUTER_API_KEY_NAME",
        "HORON_AGENT_OPENROUTER_ENV_FILE",
        "HORON_AGENT_OPENROUTER_CACHE_NAMESPACE",
        "HORON_AGENT_OPENROUTER_PROVIDER_FEATURES",
        "HORON_AGENT_OPENROUTER_TRANSPORT_STATE",
        "HORON_AGENT_OPENROUTER_ALLOW_NO_AUTH",
        "HORON_AGENT_OPENROUTER_MODEL_CATALOG",
        "HORON_AGENT_OPENROUTER_MODEL",
        "HORON_AGENT_OPENROUTER_STATIC_MODELS",
        "HORON_AGENT_OPENAI_COMPAT_API_BASE",
        "HORON_AGENT_OPENAI_COMPAT_API_KEY_NAME",
        "HORON_AGENT_OPENAI_COMPAT_ENV_FILE",
        "HORON_AGENT_OPENAI_COMPAT_DEFAULT_MODEL",
        "HORON_AGENT_OPENAI_COMPAT_LOCAL_ENABLED",
        "OPENAI_COMPAT_API_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "HORON_AGENT_RUNTIME_PROVIDER",
        "HORON_AGENT_ACTIVE_PROVIDER",
        "HORON_AGENT_INITIAL_PROVIDER_EXPLICIT",
        "HORON_AGENT_OPENAI_MODEL",
        "HORON_AGENT_SAME_PROVIDER_ACCOUNT_FAILOVER",
        "HORON_AGENT_NAMED_PROVIDER_PROFILE",
        "HORON_AGENT_PROVIDER_PROFILE_ACTIVE",
        "HORON_AGENT_PROVIDER_PROFILE_NAME",
    ];
    for profile in crate::provider_catalog::openai_compatible_profiles() {
        if !profile_env_keys.contains(&profile.api_key_env) {
            profile_env_keys.push(profile.api_key_env);
        }
    }
    let saved_profile_env = profile_env_keys
        .into_iter()
        .map(|key| (key, std::env::var_os(key)))
        .collect::<Vec<_>>();
    crate::env::set_var("HORON_HOME", temp.path());
    for (key, _) in &saved_profile_env {
        crate::env::remove_var(key);
    }
    // The in-memory model catalog services are process-global; earlier tests
    // may have hydrated scopes (fixture models) that would corrupt this test's
    // known_*_model_ids() validation, and vice versa. Reset on entry and exit
    // so neither direction leaks.
    crate::provider::models::reset_model_catalog_services_for_tests();

    let result = f();

    crate::provider::models::reset_model_catalog_services_for_tests();
    if let Some(prev_home) = prev_home {
        crate::env::set_var("HORON_HOME", prev_home);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
    for (key, value) in saved_profile_env {
        if let Some(value) = value {
            crate::env::set_var(key, value);
        } else {
            crate::env::remove_var(key);
        }
    }
    result
}

fn enter_test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
}

fn write_provider_config(contents: &str) {
    let home = crate::storage::horon_agent_dir().expect("horon-agent home");
    std::fs::create_dir_all(home.join("config")).expect("create config dir");
    std::fs::write(home.join("config.toml"), contents).expect("write config.toml");
    crate::config::Config::invalidate_cache();
}

/// A resume and `/model` switch by `<profile>:<model>`. A profile of the
/// user's own may share a built-in provider's name, and a model id may hold a
/// colon; both used to be sent to the built-in endpoint of that name.
#[test]
fn a_model_spec_selects_the_configured_profile_whatever_its_name() {
    for name in ["deepseek", "openai", "openai-api"] {
        with_clean_provider_test_env(|| {
            write_provider_config(&format!(
                r#"
[providers.{name}]
type = "openai-compatible"
base_url = "http://127.0.0.1:18080/v1"
auth = "none"
default_model = "one"

[[providers.{name}.models]]
id = "one"

[[providers.{name}.models]]
id = "mistral:7b"
"#
            ));
            let provider = MultiProvider::from_named_provider_profile(name).expect("build the profile runtime");
            for spec in ["mistral:7b".to_string(), format!("{name}:mistral:7b")] {
                provider.set_model(&format!("{name}:one")).expect("select by profile");
                assert_eq!(provider.model(), "one");
                provider.set_model(&spec).expect("select a model id with a colon");
                assert_eq!(provider.model(), "mistral:7b", "{spec}");
                assert_eq!(provider.display_name(), name);
                // What the session stores, and what a resume makes of it.
                let key = MultiProvider::session_provider_key_after_model_switch(
                    &spec,
                    provider.name(),
                    None,
                    provider.session_provider_key().as_deref(),
                );
                assert_eq!(key.as_deref(), Some(name));
                assert_eq!(
                    MultiProvider::model_switch_request_for_session_route("mistral:7b", key.as_deref(), None),
                    format!("{name}:mistral:7b")
                );
            }
            // A worker that was given another provider's model does not stay here.
            assert_eq!(
                MultiProvider::model_switch_request_for_session_route("openai-oauth:gpt", Some(name), None),
                "openai-oauth:gpt"
            );
        });
    }
}

/// An explicit `openai:` prefix names the built-in [OI] runtime, so it must
/// never be absorbed by the active [OI]-compatible profile. This build ships
/// only the direct runtime, so the switch has to fail and name both the
/// missing built-in runtime and the profile the request would have leaked to.
#[test]
fn explicit_openai_prefix_never_falls_through_to_active_profile() {
    with_clean_provider_test_env(|| {
        write_provider_config(
            r#"
[providers.qa]
type = "openai-compatible"
base_url = "http://127.0.0.1:18080/v1"
auth = "none"
default_model = "qa-model"

[[providers.qa.models]]
id = "qa-model"
"#,
        );

        let provider = MultiProvider::from_named_provider_profile("qa").expect("build the profile runtime");
        assert!(
            provider.openai_provider().is_none(),
            "the scenario under test has no built-in [OI] runtime"
        );
        assert_eq!(provider.model(), "qa-model");
        assert_eq!(provider.display_name(), "qa");

        let error = provider
            .set_model("openai:gpt-5")
            .expect_err("an explicit [OI] route must not land on the active profile");
        let message = error.to_string();
        assert!(
            message.contains("'qa'"),
            "the error must name the active profile the route was kept off: {message}"
        );
        assert!(
            message.contains("built-in OpenAI runtime is not available"),
            "the error must name the missing built-in [OI] runtime: {message}"
        );
        assert!(
            !message.contains("No OpenAI-compatible provider is configured"),
            "{message}"
        );

        assert_eq!(provider.model(), "qa-model", "the profile model must not change");
        assert_eq!(
            provider.display_name(),
            "qa",
            "the profile must stay the active runtime"
        );
        assert_eq!(
            provider.execution_provider().expect("profile runtime").name(),
            horon_agent_provider_openai::PROVIDER_NAME,
            "the profile runtime must still execute requests"
        );

        // The pre-existing selection semantics survive: a profile-prefixed spec
        // and a bare model both stay on the active profile.
        provider.set_model("qa:qa-model").expect("select the profile route");
        assert_eq!(provider.model(), "qa-model");
        provider
            .set_model("qa-model")
            .expect("a bare model stays on the active profile");
        assert_eq!(provider.model(), "qa-model");
        assert_eq!(provider.display_name(), "qa");
    });
}

/// One loopback server that records the request head of what it is sent and
/// answers with an empty SSE body.
///
/// A profile's extra headers are not exposed by any accessor, so the only
/// honest way to check the `anthropic-version` default is to read the request
/// the wire actually sends.
struct RecordingServer {
    base_url: String,
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    stop: Arc<std::sync::atomic::AtomicUsize>,
    accept: Option<std::thread::JoinHandle<()>>,
}

impl RecordingServer {
    fn start() -> Self {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        listener.set_nonblocking(true).expect("non-blocking listener");
        let address = listener.local_addr().expect("loopback address");
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_thread = Arc::clone(&seen);
        let stop_thread = Arc::clone(&stop);
        let accept = std::thread::spawn(move || {
            while stop_thread.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok();
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 2048];
                        let mut content_length = 0usize;
                        loop {
                            let read = match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(read) => read,
                            };
                            buffer.extend_from_slice(&chunk[..read]);
                            let text = String::from_utf8_lossy(&buffer).to_string();
                            if let Some(end) = text.find("\r\n\r\n") {
                                if content_length == 0 {
                                    content_length = text[..end]
                                        .lines()
                                        .filter_map(|line| line.split_once(':'))
                                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                                        .and_then(|(_, value)| value.trim().parse().ok())
                                        .unwrap_or(0);
                                }
                                if buffer.len() >= end + 4 + content_length {
                                    break;
                                }
                            }
                        }
                        if let Ok(text) = String::from_utf8(buffer) {
                            seen_thread
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push(text);
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                              Connection: close\r\nContent-Length: 0\r\n\r\n",
                        );
                        let _ = stream.flush();
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
        });
        Self {
            base_url: format!("http://{address}/v1"),
            seen,
            stop,
            accept: Some(accept),
        }
    }

    /// The header block of the last request, lowercased for comparisons.
    fn last_request_headers(&self) -> String {
        let seen = self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let request = seen.last().cloned().unwrap_or_default();
        let head = match request.find("\r\n\r\n") {
            Some(end) => request[..end].to_string(),
            None => request,
        };
        head.to_ascii_lowercase()
    }

    /// The JSON body of the last request, parsed.
    fn last_request_body(&self) -> serde_json::Value {
        let seen = self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let request = seen.last().cloned().unwrap_or_default();
        let body = match request.find("\r\n\r\n") {
            Some(end) => &request[end + 4..],
            None => "",
        };
        serde_json::from_str(body).unwrap_or_else(|error| panic!("the request body must be JSON: {error}: {body}"))
    }

    fn request_count(&self) -> usize {
        self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).len()
    }
}

impl Drop for RecordingServer {
    fn drop(&mut self) {
        self.stop.store(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

/// The `type` of a `[providers.<name>]` profile decides the wire, and every
/// wire keeps the one runtime name the product reports.
#[test]
fn named_profile_type_decides_the_wire_every_runtime_reports() {
    with_clean_provider_test_env(|| {
        write_provider_config(
            r#"
[providers.chat]
type = "openai-compatible"
base_url = "http://127.0.0.1:18080/v1"
auth = "none"
default_model = "chat-model"

[[providers.chat.models]]
id = "chat-model"

[providers.responses]
type = "openai-responses"
base_url = "http://127.0.0.1:18080/v1"
auth = "none"
default_model = "responses-model"

[[providers.responses.models]]
id = "responses-model"

[providers.messages]
type = "anthropic-compatible"
base_url = "http://127.0.0.1:18080/v1"
auth = "none"
default_model = "messages-model"

[[providers.messages.models]]
id = "messages-model"

[providers.gemini]
type = "gemini-compatible"
base_url = "http://127.0.0.1:18080/v1beta"
auth = "none"
default_model = "gemini-model"

[[providers.gemini.models]]
id = "gemini-model"
"#,
        );

        for (profile_name, api_method) in [
            ("chat", "chat_completions"),
            ("responses", "responses"),
            ("messages", "messages"),
            ("gemini", "generate_content"),
        ] {
            let provider = MultiProvider::from_named_provider_profile(profile_name)
                .unwrap_or_else(|error| panic!("profile '{profile_name}' must build a runtime: {error}"));
            let runtime = provider
                .execution_provider()
                .unwrap_or_else(|| panic!("profile '{profile_name}' must install its runtime"));
            assert_eq!(runtime.name(), horon_agent_provider_openai::PROVIDER_NAME);
            assert_eq!(provider.display_name(), profile_name);
            let routes = runtime.model_routes();
            assert_eq!(routes.len(), 1, "profile '{profile_name}' has one model");
            assert_eq!(
                routes[0].api_method, api_method,
                "profile '{profile_name}' must speak the wire its type names"
            );
        }
    });
}

/// An Anthropic profile that names no version header still sends the one the
/// Messages API requires, and a profile that names its own keeps it.
#[test]
fn anthropic_profiles_send_a_version_header_they_do_not_override() {
    with_clean_provider_test_env(|| {
        let server = RecordingServer::start();
        let base_url = server.base_url.clone();
        write_provider_config(&format!(
            r#"
[providers.messages-default]
type = "anthropic-compatible"
base_url = "{base_url}"
auth = "none"
default_model = "claude-qa"

[[providers.messages-default.models]]
id = "claude-qa"

[providers.messages-custom]
type = "anthropic-compatible"
base_url = "{base_url}"
auth = "none"
default_model = "claude-qa"

[[providers.messages-custom.models]]
id = "claude-qa"

[providers.messages-custom.headers]
anthropic-version = "2024-11-05"
"#,
        ));

        let runtime = enter_test_runtime();
        for (profile_name, expected_version) in [
            (
                "messages-default",
                crate::provider_catalog::ANTHROPIC_VERSION_HEADER_VALUE,
            ),
            ("messages-custom", "2024-11-05"),
        ] {
            let provider = MultiProvider::from_named_provider_profile(profile_name)
                .unwrap_or_else(|error| panic!("profile '{profile_name}' must build a runtime: {error}"));
            let runtime_handle = provider
                .execution_provider()
                .unwrap_or_else(|| panic!("profile '{profile_name}' must install its runtime"));
            let sent = runtime.block_on(async {
                runtime_handle
                    .complete(&[Message::user("ping")], &[], "be brief", None)
                    .await
            });
            assert!(sent.is_ok(), "the loopback profile answers profile '{profile_name}'");
            let headers = server.last_request_headers();
            assert!(
                headers.starts_with("post /v1/messages "),
                "the Messages wire posts to /v1/messages: {headers}"
            );
            let expected = format!("anthropic-version: {expected_version}");
            assert!(
                headers.contains(&expected),
                "profile '{profile_name}' must send '{expected}': {headers}"
            );
            assert_eq!(
                headers.matches("anthropic-version:").count(),
                1,
                "profile '{profile_name}' sends the version header exactly once: {headers}"
            );
        }
        assert_eq!(server.request_count(), 2);
    });
}

/// A per-model `reasoning_effort` in the profile is the effort the session
/// runs, not a value the operator has to repeat with `/effort`.
///
/// The runtime reports the level as soon as the profile is built, so the status
/// line draws `provider/model · high` before the first keystroke, and the first
/// request carries it. An explicit `set_reasoning_effort` stays in force, and a
/// switch to another model adopts the level that model declares.
#[test]
fn configured_model_effort_applies() {
    with_clean_provider_test_env(|| {
        let server = RecordingServer::start();
        let base_url = server.base_url.clone();
        write_provider_config(&format!(
            r#"
[providers.effort]
type = "openai-compatible"
base_url = "{base_url}"
auth = "none"
default_model = "effort-high"

[[providers.effort.models]]
id = "effort-high"
reasoning_effort = "high"
context_window = 128000

[[providers.effort.models]]
id = "effort-low"
reasoning_effort = "low"
context_window = 8192
input = ["text"]

[[providers.effort.models]]
id = "effort-none"
"#,
        ));

        let provider =
            MultiProvider::from_named_provider_profile("effort").expect("the effort profile must build a runtime");
        let runtime = provider
            .execution_provider()
            .expect("the effort profile must install its runtime");
        assert_eq!(runtime.context_window(), 128_000);
        assert!(runtime.supports_image_input());
        assert_eq!(
            runtime.reasoning_effort().as_deref(),
            Some("high"),
            "a session on the profile's default model reports the configured level with no client call"
        );

        let tokio_runtime = enter_test_runtime();
        let send = |prompt: &str| {
            let sent = tokio_runtime
                .block_on(async { runtime.complete(&[Message::user(prompt)], &[], "be brief", None).await });
            assert!(sent.is_ok(), "the loopback profile answers '{prompt}'");
            server.last_request_body()
        };

        let body = send("first");
        assert_eq!(body["model"], "effort-high");
        assert_eq!(
            body["reasoning_effort"], "high",
            "the configured level reaches the first request without a client call: {body}"
        );

        runtime.set_reasoning_effort("xhigh").expect("xhigh is a valid level");
        let body = send("explicit");
        assert_eq!(
            body["reasoning_effort"], "xhigh",
            "an explicit effort overrides the configured level: {body}"
        );

        runtime
            .set_model("effort-low")
            .expect("the profile declares its other model");
        assert_eq!(runtime.fork().context_window(), 8_192);
        assert!(
            !runtime.supports_image_input(),
            "a model declared with text input gets no images"
        );
        assert_eq!(
            runtime.reasoning_effort().as_deref(),
            Some("low"),
            "a model switch adopts the level the new model declares"
        );
        let body = send("switched");
        assert_eq!(body["model"], "effort-low");
        assert_eq!(
            body["reasoning_effort"], "low",
            "the switched model sends its own level: {body}"
        );

        runtime
            .set_model("effort-none")
            .expect("the profile declares the third model");
        assert_eq!(
            runtime.reasoning_effort().as_deref(),
            Some("low"),
            "a model that declares no level leaves the effort in force"
        );

        assert_eq!(server.request_count(), 3);
    });
}

async fn stalled_stream_endpoint(initial_events: &str) -> String {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let address = listener.local_addr().expect("fixture address");
    let initial_events = initial_events.to_owned();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.expect("accept request");
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        loop {
            line.clear();
            let bytes = socket.read_line(&mut line).await.expect("read request headers");
            assert_ne!(bytes, 0, "request ended before its headers");
            if line == "\r\n" {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
             Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n",
            initial_events.len(),
            initial_events
        );
        socket
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .expect("send events");
        // Keep the connection open without finishing the chunked body.
        std::future::pending::<()>().await;
    });
    format!("http://{address}/v1")
}

async fn stalled_profile_stream(initial_events: &str, first: u32, idle: u32) -> EventStream {
    let base_url = stalled_stream_endpoint(initial_events).await;
    let config = toml::from_str(&format!(
        "base_url = '{base_url}'\nauth = 'none'\ndefault_model = 'fixture'\n\
         stream_first_event_timeout_secs = {first}\nstream_idle_timeout_secs = {idle}"
    ))
    .expect("parse profile settings");
    let provider = external::build_named_openai_compatible_runtime("fixture", &config).expect("build profile");
    provider
        .fork()
        .complete(&[Message::user("test")], &[], "", None)
        .await
        .expect("fixture returns response headers")
}

#[tokio::test]
async fn profile_idle_timeout_uses_its_own_budget_after_text() {
    use crate::message::StreamEvent;
    use futures::StreamExt;
    let mut stream = stalled_profile_stream(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"}}]}\n\n",
        5,
        1,
    )
    .await;
    assert!(matches!(stream.next().await, Some(Ok(StreamEvent::TextDelta(text))) if text == "hello"));
    let next = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
        .await
        .expect("idle deadline expires before the startup budget")
        .expect("stream reports an error")
        .expect_err("the established stream went silent");
    assert!(next.to_string().contains("idle timeout"), "{next}");
}

/// An endpoint that answers one request with `models`.
async fn model_list_endpoint(models: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let address = listener.local_addr().expect("fixture address");
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept request");
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await.expect("read request headers"));
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\
             Content-Length: {}\r\n\r\n{models}",
            models.len()
        );
        socket.write_all(response.as_bytes()).await.expect("send the list");
    });
    format!("http://{address}/v1")
}

#[tokio::test]
async fn sessions_of_a_profile_share_what_its_endpoint_told_and_keep_their_own_choices() {
    let base_url = model_list_endpoint(r#"{"data":[{"id":"found"}]}"#).await;
    let config: crate::config::NamedProviderConfig = toml::from_str(&format!(
        "base_url = '{base_url}'\nauth = 'none'\ndefault_model = 'first'"
    ))
    .expect("parse profile settings");
    let open = |config| external::build_named_openai_compatible_runtime("shared", config).expect("build profile");

    let one = open(&config);
    one.refresh_model_catalog()
        .await
        .expect("the endpoint lists its models");
    one.set_model("found").expect("select a listed model");
    one.set_reasoning_effort("high").expect("high is a valid level");

    let two = open(&config);
    assert_eq!(two.available_models_display(), ["first", "found"]);
    assert_eq!(two.model(), "first");
    assert_eq!(two.reasoning_effort(), None);

    let mut edited = config.clone();
    edited.default_model = Some("second".to_owned());
    let after_edit = open(&edited);
    assert_eq!(after_edit.available_models_display(), ["second"]);
    assert_eq!(after_edit.model(), "second");
}

#[test]
fn sessions_of_a_built_in_profile_share_a_runtime_until_its_credential_changes() {
    with_clean_provider_test_env(|| {
        let tokio_runtime = enter_test_runtime();
        let base_url = tokio_runtime.block_on(model_list_endpoint(r#"{"data":[{"id":"found"}]}"#));
        crate::env::set_var("HORON_AGENT_OPENAI_COMPAT_API_BASE", &base_url);
        crate::env::set_var("HORON_AGENT_OPENAI_COMPAT_DEFAULT_MODEL", "first");
        crate::env::set_var("OPENAI_COMPAT_API_KEY", "key-before");
        let open = || {
            external::build_openai_compatible_profile_runtime(crate::provider_catalog::OPENAI_COMPAT_PROFILE)
                .expect("build the built-in profile")
        };

        let one = open();
        tokio_runtime
            .block_on(one.refresh_model_catalog())
            .expect("the endpoint lists its models");
        one.set_model("found").expect("select a listed model");

        let two = open();
        assert_eq!(two.available_models_display(), ["first", "found"]);
        assert_eq!(two.model(), "first");

        crate::env::set_var("OPENAI_COMPAT_API_KEY", "key-after");
        assert_eq!(open().available_models_display(), ["first"]);
    });
}

#[test]
fn a_replaced_credential_reaches_the_next_session_of_a_profile() {
    with_clean_provider_test_env(|| {
        let server = RecordingServer::start();
        write_provider_config(&format!(
            r#"
[providers.rotated]
type = "openai-compatible"
base_url = "{}"
api_key_env = "OPENAI_COMPAT_API_KEY"
default_model = "rotated-model"
"#,
            server.base_url
        ));
        let tokio_runtime = enter_test_runtime();
        for key in ["key-before", "key-after"] {
            crate::env::set_var("OPENAI_COMPAT_API_KEY", key);
            let provider = MultiProvider::from_named_provider_profile("rotated").expect("build the profile runtime");
            let runtime = provider.execution_provider().expect("profile runtime");
            let sent = tokio_runtime.block_on(async { runtime.complete(&[Message::user("hi")], &[], "", None).await });
            assert!(sent.is_ok(), "the loopback profile answers with '{key}'");
            let headers = server.last_request_headers();
            assert!(headers.contains(&format!("authorization: bearer {key}")), "{headers}");
        }
    });
}

#[path = "aux_boundary_tests.rs"]
mod aux_boundary;
