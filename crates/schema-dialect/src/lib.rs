//! Provider JSON Schema compatibility, as a system rather than a patch queue.
//!
//! # The recurring bug
//!
//! horon-agent sends its entire tool array on every request. Providers each accept a
//! different subset of JSON Schema, so a single construct emitted by one MCP
//! server does not degrade one tool: it 400s every turn and takes the provider
//! offline. Issues #446, #495, #543, #655, #687, #711, #713 and #754 are all
//! this same bug with a different keyword, and each was fixed by appending that
//! keyword to a hand-written per-provider deny-list.
//!
//! A deny-list only contains what has already broken for a user, so that loop
//! cannot converge. This crate replaces it with three layers:
//!
//! 1. **Prevention** ([`registry`], [`dialect`]) - each provider declares the
//!    subset it *accepts*. Unknown constructs are dropped instead of forwarded,
//!    so a keyword nobody has seen yet is inert rather than fatal.
//! 2. **Recovery** ([`rejection`]) - when a provider rejects something anyway,
//!    its error text is parsed into the offending keyword so the turn can be
//!    retried without it, instead of failing in front of the user.
//! 3. **Memory** ([`quirks`]) - the learned rejection is persisted, so it costs
//!    one wasted round trip ever, not one per request, and the fix propagates
//!    without waiting for a horon-agent release.
//!
//! # Adding a provider
//!
//! Add a [`dialect::DialectSpec`] to [`registry`] listing the keywords it is
//! observed to accept, then call [`normalize`] where tools are built. Do not
//! write a new recursion: [`dialect::apply`] handles keyword classification,
//! and a bug fixed there is fixed for every provider at once.

pub mod conformance;
pub mod dialect;
pub mod keyword;
pub mod quirks;
pub mod registry;
pub mod rejection;

pub use conformance::{
    ConformanceError, must_not_contain_unsupported_constructs, must_preserve_meaning, untyped_properties,
};
pub use dialect::{DialectSpec, DialectTransforms, DropLog, LearnedQuirks};
pub use keyword::{KeywordRole, keyword_role};
pub use rejection::{SchemaRejection, classify, is_schema_error};

use serde_json::Value;

/// Normalize a tool-parameter schema for `spec`, applying anything already
/// learned about that provider. This is the entry point provider crates use.
pub fn normalize(schema: &Value, spec: &DialectSpec) -> Value {
    normalize_reporting(schema, spec, &mut dialect::DropLog::disabled())
}

/// [`normalize`], also recording every keyword and format the dialect removed.
///
/// A caller that reports degradations uses this entry point; every other caller
/// keeps [`normalize`], whose disabled log costs one branch per dropped keyword
/// and nothing on the common path where nothing is dropped.
pub fn normalize_reporting(schema: &Value, spec: &DialectSpec, drops: &mut dialect::DropLog<'_>) -> Value {
    let learned = quirks::learned_for(spec.id);
    if learned.is_empty() {
        dialect::apply_reporting(schema, spec, drops)
    } else {
        dialect::apply_with_quirks_reporting(schema, spec, &learned, drops)
    }
}

/// What a caller should do after a provider rejected a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Not a schema problem; handle the error normally.
    NotSchemaRelated,
    /// A schema rejection naming something new. The tool schemas have been
    /// re-normalized to exclude it, so retrying the request should succeed.
    RetryWithoutConstruct {
        /// Human-readable description for the log line.
        description: String,
    },
    /// A schema rejection that retrying cannot fix, either because it names
    /// something horon-agent already strips or because it names nothing actionable.
    /// The message explains what to add to the dialect.
    Unrecoverable { hint: String },
}

/// Classify a provider failure and, when it is a learnable schema rejection,
/// record it so the next [`normalize`] call strips it.
///
/// Returns [`RecoveryAction::RetryWithoutConstruct`] at most once per distinct
/// construct per dialect, which is what bounds the retry loop: a second
/// rejection naming the same keyword reports as unrecoverable instead of
/// retrying forever.
pub fn recover_from_error(message: &str, spec: &DialectSpec) -> RecoveryAction {
    let Some(rejection) = rejection::classify(message) else {
        if rejection::is_schema_error(message) {
            return RecoveryAction::Unrecoverable {
                hint: format!(
                    "provider `{}` rejected the tool schemas but did not name the construct; \
                     the raw error is the only diagnostic available",
                    spec.id
                ),
            };
        }
        return RecoveryAction::NotSchemaRelated;
    };

    let mut learned_something = false;
    let mut described = Vec::new();

    // Learn every keyword the response named, not just the first. A Gemini 400
    // reports one `fieldViolations` entry per bad keyword, so learning them one
    // per turn would burn a failed request for each (observed live: a single
    // response naming both `dependentRequired` and `unevaluatedItems`).
    for keyword in &rejection.keywords {
        let keyword = keyword.as_str();
        // A load-bearing keyword cannot be dropped without destroying the
        // tool's meaning, so this is a real bug rather than a quirk to absorb.
        if !keyword::is_droppable(keyword) {
            return RecoveryAction::Unrecoverable {
                hint: format!(
                    "provider `{}` rejected the load-bearing keyword `{keyword}`, which cannot be \
                     stripped without changing what the tool accepts; the dialect's transforms \
                     need a real fix",
                    spec.id
                ),
            };
        }
        if quirks::record_keyword(spec.id, keyword) {
            learned_something = true;
            described.push(format!("keyword `{keyword}`"));
        }
    }
    if let Some(format) = rejection.format.as_deref()
        && quirks::record_format(spec.id, format)
    {
        learned_something = true;
        described.push(format!("format `{format}`"));
    }

    if learned_something {
        let tool = rejection
            .tool
            .as_deref()
            .map(|t| format!(" (from tool `{t}`)"))
            .unwrap_or_default();
        return RecoveryAction::RetryWithoutConstruct {
            description: format!(
                "provider `{}` rejected {}{tool}; stripping it and retrying, and remembering it \
                 for future requests",
                spec.id,
                described.join(" and "),
            ),
        };
    }

    RecoveryAction::Unrecoverable {
        hint: if rejection.is_actionable() {
            format!(
                "provider `{}` rejected {} again after it was already being stripped, so the \
                 construct is not what actually failed",
                spec.id,
                rejection
                    .keyword()
                    .map(ToString::to_string)
                    .or(rejection.format)
                    .unwrap_or_else(|| "a schema construct".into())
            )
        } else {
            format!(
                "provider `{}` reported a schema error naming no actionable construct",
                spec.id
            )
        },
    }
}

/// Learn from a rejection without retrying, returning a message to show the
/// user in place of the raw provider error.
///
/// Some request paths cannot safely re-send a turn: OpenAI's streaming loop
/// owns its own retry and backoff machinery, and threading a second retry
/// through it risks doubling attempts against a rate-limited endpoint. But the
/// expensive half of recovery is *learning*, not retrying. Recording the
/// construct here means the user's next request already omits it, so a schema
/// rejection costs one failed turn instead of every turn until a release.
///
/// Returns `None` when the error is not about tool schemas, so callers can use
/// this as a pass-through predicate.
pub fn learn_from_error(message: &str, spec: &DialectSpec) -> Option<String> {
    match recover_from_error(message, spec) {
        RecoveryAction::NotSchemaRelated => None,
        RecoveryAction::RetryWithoutConstruct { description } => Some(format!(
            "{description}. This request failed, but the next one will not send it.",
        )),
        RecoveryAction::Unrecoverable { hint } => Some(hint),
    }
}
