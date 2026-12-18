//! Local draft suggestions: an optional ghost completion of the line being
//! typed, offered from the drafts this session has already sent.
//!
//! Nothing here sends, queues or stores a draft. A suggestion is a suffix kept
//! beside the editor and drawn after the caret; it reaches the input only when
//! the accept key is pressed, and `esc` puts it away. The provider is local and
//! synchronous — no socket, no harness request, no background thread — so an
//! unsent draft cannot leave the client, and a client with the setting off never
//! asks for one at all.
//!
//! A suggestion belongs to one request generation and to the exact text it was
//! computed from. A changed draft starts a new request and a new generation,
//! and an answer that names an older one is dropped rather than drawn, which is
//! what keeps a late answer from replacing text that has moved on. The work is
//! bounded at every edge: a draft longer than [`MAX_DRAFT_CHARS`] is not asked
//! about, a suffix longer than [`MAX_SUGGESTION_CHARS`] is never stored, the
//! local provider reads at most [`MAX_SCAN_ENTRIES`] history entries, and an
//! answer that took longer than the budget is discarded without being shown.

use std::time::Duration;

/// Longest draft a suggestion is computed for, in characters.
pub(crate) const MAX_DRAFT_CHARS: usize = 4_096;

/// Longest suffix a suggestion may carry, in characters.
pub(crate) const MAX_SUGGESTION_CHARS: usize = 200;

/// History entries the local provider reads before it gives up.
pub(crate) const MAX_SCAN_ENTRIES: usize = 100;

/// Time one provider call may take before its answer is thrown away.
///
/// The local provider is a bounded scan over drafts in memory and finishes far
/// inside this; a slower provider added later has its answer dropped here
/// rather than shown.
pub(crate) const BUDGET: Duration = Duration::from_millis(8);

/// One request: the generation it belongs to and the exact text it asks about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    generation: u64,
    text: String,
}

/// An answer that may still be drawn: the suffix and the text it completes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Offer {
    generation: u64,
    text: String,
    suffix: String,
}

/// The suggestion state of one editor.
///
/// A two-phase request (`begin` then `finish`) is what makes a stale answer
/// representable: the caller computes between the two calls, and `finish`
/// compares the answer's generation and text against the request in force.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Suggestions {
    enabled: bool,
    /// Bumped for every new request; an answer naming another one is stale.
    generation: u64,
    /// The draft fingerprint the last request was made for.
    synced: Option<u64>,
    /// The request an answer would belong to, if one is outstanding.
    outstanding: Option<Request>,
    /// The suffix on offer, for the generation and text it was made for.
    offer: Option<Offer>,
}

impl Suggestions {
    /// Suggestions off, as a client starts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the draft with this fingerprint has already been asked about.
    ///
    /// A disabled client is never in line with a draft, so the first frame
    /// after the setting turns on starts a request.
    pub fn is_synced(&self, fingerprint: u64) -> bool {
        self.enabled && self.synced == Some(fingerprint)
    }

    /// Start a request for the exact draft `text`.
    ///
    /// A new request always wins the generation, so an answer to the previous
    /// one can no longer be offered. `None` means the draft is one no local
    /// suggestion applies to: empty, a command line, or longer than the cap.
    pub fn begin(&mut self, fingerprint: u64, text: &str) -> Option<Request> {
        self.skip(fingerprint);
        if text.is_empty() || text.starts_with('/') || text.chars().count() > MAX_DRAFT_CHARS {
            return None;
        }
        let request = Request {
            generation: self.generation,
            text: text.to_string(),
        };
        self.outstanding = Some(request.clone());
        Some(request)
    }

    /// Note that the draft was seen, without asking a provider about it.
    ///
    /// Used for a draft the caller already knows is past the cap: the text is
    /// never built, so the bound holds before the allocation rather than after
    /// it.
    pub fn skip(&mut self, fingerprint: u64) {
        self.enabled = true;
        self.generation = self.generation.wrapping_add(1);
        self.synced = Some(fingerprint);
        self.outstanding = None;
        self.offer = None;
    }

    /// Offer the answer to `request`, or drop it as stale.
    ///
    /// The answer is kept only when it names the request in force, when it
    /// arrived inside the budget, and when it is a single-line suffix within
    /// the size cap. Anything else leaves the editor exactly as it was.
    pub fn finish(&mut self, request: &Request, suffix: &str, elapsed: Duration) -> bool {
        if elapsed > BUDGET {
            return false;
        }
        if self.outstanding.as_ref() != Some(request) {
            return false;
        }
        if self.generation != request.generation {
            return false;
        }
        let count = suffix.chars().count();
        if count == 0 || count > MAX_SUGGESTION_CHARS {
            return false;
        }
        if suffix.chars().any(char::is_control) {
            return false;
        }
        self.offer = Some(Offer {
            generation: request.generation,
            text: request.text.clone(),
            suffix: suffix.to_string(),
        });
        true
    }

    /// Turn suggestions off and forget any request or answer.
    pub fn withdraw(&mut self) {
        self.enabled = false;
        self.synced = None;
        self.outstanding = None;
        self.offer = None;
    }

    /// Whether an answer exists for the generation in force.
    ///
    /// Cheap enough for a frame to check before it builds the draft's text for
    /// the exact comparison.
    pub fn pending(&self) -> bool {
        self.enabled
            && self
                .offer
                .as_ref()
                .is_some_and(|offer| offer.generation == self.generation)
    }

    /// Like `visible`, checking the offered draft through a predicate so the
    /// caller does not have to materialize a `String` for the check.
    pub(crate) fn visible_if(&self, matches: impl FnOnce(&str) -> bool) -> Option<&str> {
        let offer = self.offer.as_ref()?;
        if !self.enabled || offer.generation != self.generation || !matches(&offer.text) {
            return None;
        }
        Some(offer.suffix.as_str())
    }

    /// Accept the offered suffix when `matches` confirms the draft text.
    pub(crate) fn accept_suffix(&mut self, matches: impl FnOnce(&str) -> bool) -> Option<String> {
        let suffix = self.visible_if(matches)?.to_string();
        self.offer = None;
        Some(suffix)
    }

    /// Put the answer away without changing the draft; `false` when none was on
    /// offer.
    pub fn dismiss(&mut self) -> bool {
        self.offer.take().is_some()
    }
}

/// The rest of the newest draft that starts with `draft`, for a local provider.
///
/// Only one line is ever suggested: a draft completed across a line break
/// cannot be drawn after the caret, so a multi-line entry is skipped. The scan
/// is bounded by [`MAX_SCAN_ENTRIES`] and the suffix by [`MAX_SUGGESTION_CHARS`],
/// so a long history costs the same as a short one.
pub(crate) fn local_suffix<'a>(draft: &str, drafts: impl Iterator<Item = &'a str>) -> Option<String> {
    if draft.is_empty() || draft.chars().count() > MAX_DRAFT_CHARS {
        return None;
    }
    drafts.take(MAX_SCAN_ENTRIES).find_map(|entry| {
        if entry.len() <= draft.len() || !entry.starts_with(draft) {
            return None;
        }
        let suffix = &entry[draft.len()..];
        let count = suffix.chars().count();
        if count == 0 || count > MAX_SUGGESTION_CHARS {
            return None;
        }
        if suffix.chars().any(char::is_control) {
            return None;
        }
        if suffix.trim().is_empty() {
            return None;
        }
        Some(suffix.to_string())
    })
}
