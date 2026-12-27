//! Wire protocol selection and the parts every wire shares.
//!
//! One provider struct serves four request shapes. Only the endpoint, the body,
//! the stream parser, the error label, the usage semantics and the reported
//! `api_method` differ, so they are selected here from a single enum instead of
//! being forked into separate providers. [`WireSseStream`](sse::WireSseStream)
//! carries the SSE framing every wire reads the same way, and
//! [`turns::normalize`] prepares a conversation whose tool calls and results do
//! not pair up the way the non-OpenAI wires require.

use horon_agent_schema_dialect::{DialectSpec, registry};

pub mod anthropic;
pub mod gemini;
pub mod responses;
pub mod sse;
pub(crate) mod tolerance;
pub mod turns;

/// Which request and response shape a profile speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WireProtocol {
    /// `POST {base}/chat/completions`. The shape the provider has always used.
    #[default]
    ChatCompletions,
    /// `POST {base}/responses`, OpenAI's Responses API.
    Responses,
    /// `POST {base}/messages`, the Anthropic Messages API.
    AnthropicMessages,
    /// `POST {base}/models/{model}:streamGenerateContent?alt=sse`.
    GeminiGenerateContent,
}

impl WireProtocol {
    /// Display label that opens a failure message for this wire.
    ///
    /// The shared failover classifier keys on the words after the label, so all
    /// four keep one sentence shape and only the opening words change.
    pub fn label(self) -> &'static str {
        match self {
            Self::ChatCompletions => "OpenAI-compatible",
            Self::Responses => "OpenAI Responses",
            Self::AnthropicMessages => "Anthropic-compatible",
            Self::GeminiGenerateContent => "Gemini-compatible",
        }
    }

    /// The `api_method` this wire reports in model-route metadata.
    pub fn api_method(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
            Self::AnthropicMessages => "messages",
            Self::GeminiGenerateContent => "generate_content",
        }
    }

    /// The absolute URL this wire posts to.
    ///
    /// `base_url` normally arrives already trimmed of a trailing `/`; it is
    /// trimmed again here so a profile that was written with one still reaches
    /// the same path. A base that already ends with the wire's path is used
    /// unchanged, which is how a profile may point at the full endpoint.
    ///
    /// Gemini's path carries the model, so naming the method on the base has two
    /// accepted forms: the full `…:streamGenerateContent?alt=sse` is returned
    /// unchanged, and a bare `…:streamGenerateContent` gets only `?alt=sse`
    /// appended. Either way the model in the base wins over the `model`
    /// argument, since the path can name only one.
    pub fn endpoint(self, base_url: &str, model: &str) -> String {
        let base = base_url.trim_end_matches('/');
        match self {
            Self::ChatCompletions => joined(base, crate::chat::request::CHAT_COMPLETIONS_PATH),
            Self::Responses => joined(base, "responses"),
            Self::AnthropicMessages => joined(base, "messages"),
            Self::GeminiGenerateContent => gemini_endpoint(base, model),
        }
    }

    /// Whether the reported input tokens already include the cached ones.
    ///
    /// Every wire here reports an inclusive input count except Anthropic, whose
    /// `input_tokens` excludes the cache reads and writes it reports separately,
    /// so a caller that adds them up has to know which arithmetic applies.
    pub fn usage_is_inclusive(self) -> bool {
        !matches!(self, Self::AnthropicMessages)
    }

    /// The dialect this wire's tool schemas are normalized with.
    ///
    /// Responses carries the same function-parameters subset as Chat Completions,
    /// so it shares the OpenAI allow-list; the other two are narrower and reject
    /// constructs the OpenAI list accepts.
    pub fn dialect(self) -> &'static DialectSpec {
        match self {
            Self::ChatCompletions | Self::Responses => &registry::OPENAI,
            Self::AnthropicMessages => &registry::ANTHROPIC,
            Self::GeminiGenerateContent => &registry::GEMINI,
        }
    }

    /// What a failed response body is described as in an error message.
    pub fn error_context(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat completions",
            Self::Responses => "responses",
            Self::AnthropicMessages => "messages",
            Self::GeminiGenerateContent => "generate content",
        }
    }
}

/// `base` plus `path`, unless `base` already ends with that path.
fn joined(base: &str, path: &str) -> String {
    match base.strip_suffix(path) {
        Some(head) if head.ends_with('/') => base.to_string(),
        _ => format!("{base}/{path}"),
    }
}

/// The Gemini streaming URL for `model`, honouring a base that names the method.
///
/// A model id may be written either bare (`gemini-2.5-pro`) or with the
/// resource prefix the Gemini API itself uses (`models/gemini-2.5-pro`). The
/// path already carries `models/`, so one leading prefix is dropped here rather
/// than sent twice, which the server would reject.
fn gemini_endpoint(base: &str, model: &str) -> String {
    const METHOD: &str = ":streamGenerateContent";
    const QUERY: &str = "?alt=sse";
    if base.ends_with(&format!("{METHOD}{QUERY}")) {
        base.to_string()
    } else if base.ends_with(METHOD) {
        format!("{base}{QUERY}")
    } else {
        let model = model.strip_prefix("models/").unwrap_or(model);
        joined(base, &format!("models/{model}{METHOD}{QUERY}"))
    }
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod provider_tests;
