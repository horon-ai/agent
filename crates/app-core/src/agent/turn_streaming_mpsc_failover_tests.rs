use super::*;
use async_trait::async_trait;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::auth::test_sandbox::AuthTestSandbox;
use crate::provider::{EventStream, ModelRoute, ProviderFailoverPrompt, RouteSelection};

const TARGET_ROUTE: &str = "openai-api:gpt-5.4";
const START_MODEL: &str = "test-model-a";

fn write_provider_settings_with_fallbacks(
    sandbox: &AuthTestSandbox,
    autonomous_failover: bool,
    max_attempts: u32,
    fallback_models: &[&str],
) {
    let fallback_line = if fallback_models.is_empty() {
        String::new()
    } else {
        let joined = fallback_models
            .iter()
            .map(|model| format!("\"{model}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!("fallback_models = [{joined}]\n")
    };
    std::fs::write(
        sandbox.root().join("config.toml"),
        format!(
            "[provider]\nautonomous_failover = {autonomous_failover}\nautonomous_failover_max_attempts = {max_attempts}\n\n\
             [providers.main]\nbase_url = \"http://127.0.0.1:1/v1\"\nauth = \"none\"\ndefault_model = \"{START_MODEL}\"\n{fallback_line}\n\
             [providers.spare]\nbase_url = \"http://127.0.0.1:2/v1\"\nauth = \"none\"\ndefault_model = \"spare-model\"\n"
        ),
    )
    .expect("write settings file");
    crate::config::Config::invalidate_cache();
}

fn write_provider_settings(sandbox: &AuthTestSandbox, autonomous_failover: bool, max_attempts: u32) {
    write_provider_settings_with_fallbacks(sandbox, autonomous_failover, max_attempts, &[]);
}

fn api_key_route(model: &str) -> ModelRoute {
    ModelRoute {
        model: model.to_string(),
        provider: "[OI]".to_string(),
        api_method: "openai-api".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
        usage: None,
    }
}

fn failover_prompt() -> ProviderFailoverPrompt {
    ProviderFailoverPrompt {
        from_provider: "claude".to_string(),
        from_label: "Claude (work)".to_string(),
        to_provider: "openai".to_string(),
        to_label: "[OI] API key".to_string(),
        target_route: Some(TARGET_ROUTE.to_string()),
        reason: "429 Too Many Requests".to_string(),
        estimated_input_chars: 1200,
        estimated_input_tokens: 300,
    }
}

fn failover_error() -> anyhow::Error {
    anyhow::Error::new(crate::provider::FailoverRequired::new(failover_prompt()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    PartialThenFailOnce,
    /// The `main` profile answers 503 to everything; any other one works.
    MainIsDown,
    /// `START_MODEL` on `main` answers HTTP 529 without naming "overloaded";
    /// any fallback model or other profile succeeds.
    StartModelReturns529,
}

struct StreamingFailoverProvider {
    profile: StdMutex<String>,
    model: StdMutex<String>,
    routes: Vec<ModelRoute>,
    applied: StdMutex<Vec<RouteSelection>>,
    calls: AtomicUsize,
    behavior: Behavior,
}

impl StreamingFailoverProvider {
    fn new(behavior: Behavior) -> Self {
        Self {
            profile: StdMutex::new("main".to_string()),
            model: StdMutex::new(START_MODEL.to_string()),
            routes: vec![api_key_route("gpt-5.4")],
            applied: StdMutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            behavior,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for StreamingFailoverProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        match (self.behavior, call) {
            (Behavior::PartialThenFailOnce, 0) => {
                let events: Vec<anyhow::Result<StreamEvent>> = vec![
                    Ok(StreamEvent::TextDelta("partial answer".to_string())),
                    Err(failover_error()),
                ];
                Ok(Box::pin(futures::stream::iter(events)))
            }
            (Behavior::MainIsDown, _) if self.session_provider_key().as_deref() == Some("main") => {
                anyhow::bail!("OpenAI-compatible provider server error (HTTP 503) at http://127.0.0.1:1/v1: outage")
            }
            (Behavior::StartModelReturns529, _)
                if self.session_provider_key().as_deref() == Some("main") && self.model() == START_MODEL =>
            {
                anyhow::bail!("Provider HTTP 529 at http://127.0.0.1:1/v1: backend busy")
            }
            _ => Ok(Box::pin(futures::stream::iter(vec![
                Ok(StreamEvent::TextDelta("partial answer".to_string())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                }),
            ]))),
        }
    }

    fn name(&self) -> &str {
        "StreamingFailoverTest"
    }

    fn model(&self) -> String {
        self.model.lock().expect("model lock").clone()
    }

    fn session_provider_key(&self) -> Option<String> {
        Some(self.profile.lock().expect("profile lock").clone())
    }

    fn set_model(&self, spec: &str) -> anyhow::Result<()> {
        let model = match spec.split_once(':') {
            Some((profile, model)) => {
                *self.profile.lock().expect("profile lock") = profile.to_string();
                model
            }
            None => spec,
        };
        *self.model.lock().expect("model lock") = model.to_string();
        Ok(())
    }

    fn set_route_selection(&self, selection: &RouteSelection) -> anyhow::Result<()> {
        self.applied.lock().expect("applied lock").push(selection.clone());
        *self.model.lock().expect("model lock") = selection.model.clone();
        Ok(())
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        self.routes.clone()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            profile: StdMutex::new(self.profile.lock().expect("profile lock").clone()),
            model: StdMutex::new(self.model()),
            routes: self.routes.clone(),
            applied: StdMutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            behavior: self.behavior,
        })
    }
}

fn setup(
    behavior: Behavior,
    autonomous_failover: bool,
) -> (
    AuthTestSandbox,
    Arc<StreamingFailoverProvider>,
    Agent,
    mpsc::UnboundedReceiver<ServerEvent>,
) {
    let sandbox = AuthTestSandbox::new().expect("isolated home");
    write_provider_settings(&sandbox, autonomous_failover, 3);
    let provider = Arc::new(StreamingFailoverProvider::new(behavior));
    let provider_dyn: Arc<dyn Provider> = provider.clone();
    let mut agent = Agent::new(provider_dyn, Registry::empty());
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "answer me".to_string(),
            cache_control: None,
        }],
    );
    let (tx, rx) = mpsc::unbounded_channel();
    crate::server::register_session_event_sink(&agent.session.id, tx);
    (sandbox, provider, agent, rx)
}

fn count_matching(events: &mut mpsc::UnboundedReceiver<ServerEvent>, matches: fn(&ServerEvent) -> bool) -> usize {
    let mut count = 0;
    while let Ok(event) = events.try_recv() {
        if matches(&event) {
            count += 1;
        }
    }
    count
}

#[tokio::test]
async fn streaming_turn_rolls_back_partial_output_and_resends_on_the_new_route() {
    let (_home, provider, mut agent, mut events) = setup(Behavior::PartialThenFailOnce, true);
    let (event_tx, mut turn_events) = mpsc::unbounded_channel();

    agent
        .run_turn_streaming_mpsc(event_tx)
        .await
        .expect("the resent turn completes");

    assert_eq!(provider.calls(), 2, "one failed stream and exactly one resend");
    assert_eq!(agent.provider_model(), "gpt-5.4", "the route actually changed");

    let rollbacks = count_matching(&mut turn_events, |event| {
        matches!(event, ServerEvent::RetryRollback { .. })
    });
    assert_eq!(rollbacks, 1, "partial output is rolled back exactly once");
    let switches = count_matching(&mut events, |event| {
        matches!(event, ServerEvent::FailoverSwitched { .. })
    });
    assert_eq!(switches, 1, "FailoverSwitched reaches the session sink once");

    let assistant_text: Vec<String> = agent
        .session
        .active_context()
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        assistant_text,
        vec!["partial answer".to_string()],
        "the resent text appears once, never duplicated"
    );
}

/// The configured `spare` profile takes the prompt `main` refused, but only when
/// an unattended run was allowed to send it there.
#[tokio::test]
async fn an_unattended_turn_moves_to_the_next_profile_only_when_allowed() {
    for allowed in [false, true] {
        let (_home, provider, mut agent, mut events) = setup(Behavior::MainIsDown, allowed);
        let (event_tx, _turn_events) = mpsc::unbounded_channel();
        let outcome = agent.run_turn_streaming_mpsc(event_tx).await;
        let switches = count_matching(
            &mut events,
            |event| matches!(event, ServerEvent::FailoverSwitched { from, to, .. } if from == "main:test-model-a" && to == "spare:spare-model"),
        );
        if allowed {
            outcome.expect("the spare profile answers");
            assert_eq!((provider.calls(), switches), (2, 1));
        } else {
            let error = outcome.expect_err("the error stands");
            assert!(error.to_string().contains("HTTP 503"), "{error}");
            assert_eq!((provider.calls(), switches), (1, 0));
        }
    }
}

/// A watched switch goes ahead only when a client that can show it either
/// confirmed it or let the countdown pass.
#[tokio::test(start_paused = true)]
async fn a_watched_switch_is_shown_first_and_can_be_refused() {
    let (_home, _provider, agent, _events) = setup(Behavior::MainIsDown, false);
    assert!(
        !agent.count_down_failover(&failover_prompt()).await,
        "a client that cannot show the countdown never has its prompt sent on"
    );

    for (answer, resent) in [(None, true), (Some("Resend now"), true), (Some("Do not resend"), false)] {
        let (tx, mut asks) = mpsc::unbounded_channel::<crate::tool::ask_bridge::AskPrompt>();
        let token = crate::tool::ask_bridge::install(&agent.session.id, tx);
        let client = tokio::spawn(async move {
            let ask = asks.recv().await.expect("the countdown is shown");
            assert!(ask.questions[0].question.contains("[OI] API key"));
            match answer {
                Some(label) => ask
                    .response_tx
                    .send(vec![horon_agent_tool_types::AskAnswer {
                        question_id: "failover".to_string(),
                        question: String::new(),
                        selected: vec![label.to_string()],
                        auto_resolved: false,
                    }])
                    .expect("the countdown is still waiting"),
                None => std::future::pending().await,
            }
        });
        assert_eq!(
            agent.count_down_failover(&failover_prompt()).await,
            resent,
            "{answer:?}"
        );
        client.abort();
        crate::tool::ask_bridge::clear(&agent.session.id, token);
    }
}

/// HTTP 529 (even without an "overloaded" phrase in the body) falls back to the
/// profile's configured `fallback_models` first, and fails over to the next
/// profile when no fallback model is configured and autonomous failover is on.
#[tokio::test]
async fn http_529_triggers_model_fallback_and_provider_failover() {
    {
        let (home, provider, mut agent, _events) = setup(Behavior::StartModelReturns529, false);
        write_provider_settings_with_fallbacks(&home, false, 3, &["fallback-model"]);
        let (event_tx, _turn_events) = mpsc::unbounded_channel();
        agent
            .run_turn_streaming_mpsc(event_tx)
            .await
            .expect("HTTP 529 falls back to the configured model");
        assert_eq!(provider.calls(), 2);
        assert_eq!(agent.provider_model(), "fallback-model");
        assert_eq!(provider.session_provider_key().as_deref(), Some("main"));
    }

    {
        let (_home, provider, mut agent, mut events) = setup(Behavior::StartModelReturns529, true);
        let (event_tx, _turn_events) = mpsc::unbounded_channel();
        agent
            .run_turn_streaming_mpsc(event_tx)
            .await
            .expect("HTTP 529 fails over to the spare profile when allowed");
        let switches = count_matching(
            &mut events,
            |event| matches!(event, ServerEvent::FailoverSwitched { from, to, .. } if from == "main:test-model-a" && to == "spare:spare-model"),
        );
        assert_eq!((provider.calls(), switches), (2, 1));
    }
}
