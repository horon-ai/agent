//! Behavior tests for `# Response Language` prompt delivery, subagent
//! inheritance, mid-session static-prefix stability, and `/language` commands.

use super::*;
use crate::agent::Agent;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use crate::tool::Registry;
use std::sync::{Arc, Mutex};

type RecordedRequest = (String, Vec<String>);

#[derive(Clone, Default)]
struct RecordingProvider {
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

#[async_trait::async_trait]
impl Provider for RecordingProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        self.record(system, messages);
        Ok(self.done_stream())
    }

    async fn complete_split(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        system_static: &str,
        system_dynamic: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        assert!(
            system_dynamic.is_empty(),
            "language directive must travel in append-only turn context, not system_dynamic: {system_dynamic:?}"
        );
        self.record(system_static, messages);
        Ok(self.done_stream())
    }

    fn name(&self) -> &str {
        "language-test-provider"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

impl RecordingProvider {
    fn record(&self, system: &str, messages: &[Message]) {
        let texts = messages
            .iter()
            .map(|msg| {
                msg.content
                    .iter()
                    .filter_map(|block| match block {
                        crate::message::ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        self.requests
            .lock()
            .expect("recording lock")
            .push((system.to_string(), texts));
    }

    fn done_stream(&self) -> EventStream {
        Box::pin(futures::stream::iter(vec![
            Ok(StreamEvent::TextDelta("ok".into())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            }),
        ]))
    }
}

struct EnglishSandbox {
    _sandbox: crate::auth::test_sandbox::AuthTestSandbox,
    prev_lang_env: Option<std::ffi::OsString>,
}

impl EnglishSandbox {
    fn new() -> Self {
        let sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let prev_lang_env = std::env::var_os("HORON_AGENT_LANGUAGE");
        crate::env::remove_var("HORON_AGENT_LANGUAGE");
        std::fs::write(sandbox.root().join("config.toml"), "[display]\nlanguage = \"en\"\n")
            .expect("write baseline en config");
        crate::config::Config::invalidate_cache();
        Self {
            _sandbox: sandbox,
            prev_lang_env,
        }
    }
}

impl Drop for EnglishSandbox {
    fn drop(&mut self) {
        match self.prev_lang_env.take() {
            Some(prev) => crate::env::set_var("HORON_AGENT_LANGUAGE", prev),
            None => crate::env::remove_var("HORON_AGENT_LANGUAGE"),
        }
        crate::config::Config::invalidate_cache();
    }
}

fn strip_clock_line(text: &str) -> String {
    text.lines()
        .filter(|line| !line.starts_with("Time: "))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn dynamic_prompt_delivers_directive_for_every_supported_language_and_preserves_technical_terms() {
    let _env = EnglishSandbox::new();
    let provider: Arc<dyn Provider> = Arc::new(RecordingProvider::default());
    let session = Session::create_with_id("lang-directive-test".to_string(), None, None);
    let agent = Agent::new_with_session(provider, Registry::empty(), session, None);

    // Baseline English with no prior switch emits 0 extra bytes in both parts.
    let en_split = agent.build_system_prompt_split(None);
    assert!(!en_split.static_part.contains("# Response Language"));
    assert!(!en_split.dynamic_part.contains("# Response Language"));

    for lang in [Language::Ko, Language::Jp, Language::Zh, Language::Es] {
        set_session_language_override("lang-directive-test", Some(LanguageSetting::Explicit(lang)));
        let split = agent.build_system_prompt_split(None);
        assert!(
            !split.static_part.contains("# Response Language"),
            "static prefix must remain cache-invariant for {lang:?}"
        );
        assert!(
            split.dynamic_part.contains("# Response Language"),
            "missing # Response Language for {lang:?}"
        );
        assert!(
            split.dynamic_part.contains(lang.english_name()),
            "missing language name for {lang:?}"
        );
        assert!(split.dynamic_part.contains("even when the user's message"));
        assert!(split.dynamic_part.contains("only if the user explicitly asks"));
        for term in ["git", "branch", "commit", "PR"] {
            assert!(
                split.dynamic_part.contains(term),
                "technical term `{term}` missing from directive for {lang:?}"
            );
        }
    }
    set_session_language_override("lang-directive-test", None);
}

#[test]
fn subagent_and_child_sessions_inherit_parent_language_directive() {
    let _env = EnglishSandbox::new();
    set_session_language_override("lang-parent", Some(LanguageSetting::Explicit(Language::Jp)));
    inherit_session_language("lang-parent", "lang-child");

    let provider: Arc<dyn Provider> = Arc::new(RecordingProvider::default());
    let child_session = Session::create_with_id("lang-child".to_string(), Some("lang-parent".to_string()), None);
    let child = Agent::new_with_session(provider, Registry::empty(), child_session, None);

    let split = child.build_system_prompt_split(None);
    assert!(!split.static_part.contains("# Response Language"));
    assert!(split.dynamic_part.contains("# Response Language"));
    assert!(split.dynamic_part.contains("Japanese"));

    set_session_language_override("lang-parent", None);
    set_session_language_override("lang-child", None);
}

#[tokio::test]
async fn mid_session_language_switch_keeps_static_prefix_identical_and_resets_cleanly_to_english() {
    let _env = EnglishSandbox::new();
    let provider = RecordingProvider::default();
    let sid = "lang-switch-mid-session";
    let session = Session::create_with_id(sid.to_string(), None, None);
    let mut agent = Agent::new_with_session(Arc::new(provider.clone()), Registry::empty(), session, None);

    // Turn 1: default English -> 0 language directives sent.
    agent.run_once_capture("first turn").await.expect("turn 1");

    // Turn 2: switch to Korean -> appends 1 Turn context with Korean directive.
    set_session_language_override(sid, Some(LanguageSetting::Explicit(Language::Ko)));
    agent.run_once_capture("second turn").await.expect("turn 2");

    // Turn 3: stay Korean -> unchanged turn context appends no duplicate copy.
    agent.run_once_capture("third turn").await.expect("turn 3");

    // Turn 4: switch back to English -> appends explicit English reset directive.
    set_session_language_override(sid, Some(LanguageSetting::Explicit(Language::En)));
    agent.run_once_capture("fourth turn").await.expect("turn 4");

    set_session_language_override(sid, None);

    let recorded = provider.requests.lock().expect("recorded requests");
    assert_eq!(recorded.len(), 4);

    let baseline_static = strip_clock_line(&recorded[0].0);
    for (idx, (system, _)) in recorded.iter().enumerate() {
        assert_eq!(
            strip_clock_line(system),
            baseline_static,
            "turn {idx} mutated static system prefix"
        );
        assert!(!system.contains("# Response Language"));
    }

    let count_directives = |msgs: &[String]| msgs.iter().filter(|m| m.contains("# Response Language")).count();
    assert_eq!(count_directives(&recorded[0].1), 0, "default en sends 0 directives");
    assert_eq!(count_directives(&recorded[1].1), 1, "ko switch appends 1 directive");
    assert!(recorded[1].1.iter().any(|m| m.contains("Korean")));
    assert_eq!(
        count_directives(&recorded[2].1),
        1,
        "steady-state ko must not duplicate directive"
    );
    assert_eq!(
        count_directives(&recorded[3].1),
        2,
        "switching back ko -> en appends explicit English reset"
    );
    assert!(
        recorded[3]
            .1
            .last()
            .is_some_and(|m| m.contains("# Response Language") && m.contains("English")),
        "last message on turn 4 should carry English reset: {:?}",
        recorded[3].1
    );
}

#[test]
fn command_language_handles_status_aliases_auto_session_scope_and_invalid_codes() {
    let _env = EnglishSandbox::new();
    let sid = "lang-cmd-session";
    set_session_language_override(sid, None);

    let (data, msg) = command_language(sid, &["ja".to_string()]).expect("ja alias");
    assert_eq!(data["setting"], "jp");
    assert_eq!(data["effective"], "jp");
    assert_eq!(data["source"], "user");
    assert_eq!(data["session_override"], false);
    assert!(msg.contains("jp · 日本語"), "{msg}");

    let (data, msg) = command_language(sid, &["session".to_string(), "ko".to_string()]).expect("session ko");
    assert_eq!(data["setting"], "ko");
    assert_eq!(data["effective"], "ko");
    assert_eq!(data["source"], "session");
    assert_eq!(data["session_override"], true);
    assert!(msg.contains("ko · 한국어"), "{msg}");

    let (data, _) = command_language(sid, &["reset".to_string()]).expect("reset session");
    assert_eq!(data["setting"], "jp");
    assert_eq!(data["effective"], "jp");
    assert_eq!(data["session_override"], false);

    let (data, _) = command_language(sid, &["auto".to_string()]).expect("auto");
    assert_eq!(data["setting"], "auto");
    assert_eq!(data["source"], "device");
    assert_eq!(data["effective"], crate::config::detected_system_language().as_str());

    let err = command_language(sid, &["fr".to_string()]).expect_err("fr rejected");
    assert!(err.to_string().contains("unsupported language"), "{err}");

    set_session_language_override(sid, None);
}

#[test]
fn explicit_language_beats_persona_language() {
    let env = EnglishSandbox::new();
    let sid = "persona-language-session";
    let korean = crate::persona::ResolvedPersona {
        language: Some(Language::Ko),
        ..crate::persona::ResolvedPersona::builtin()
    };
    // The session holds its own selection, so the language stays with it.
    crate::persona_session::set_session_persona(sid, Some("korean".to_string()));
    crate::persona_session::record_applied(sid, None, &korean);
    assert_eq!(
        effective_language_for_session(sid),
        Language::En,
        "an explicit setting wins"
    );

    std::fs::write(
        env._sandbox.root().join("config.toml"),
        "[display]\nlanguage = \"auto\"\n",
    )
    .expect("write auto config");
    crate::config::Config::invalidate_cache();
    assert_eq!(
        effective_language_for_session(sid),
        Language::Ko,
        "with auto, the persona's language answers"
    );

    set_session_language_override(sid, Some(LanguageSetting::Explicit(Language::Es)));
    assert_eq!(
        effective_language_for_session(sid),
        Language::Es,
        "a session override wins"
    );
    set_session_language_override(sid, None);
    crate::persona_session::forget_session(sid);
}
