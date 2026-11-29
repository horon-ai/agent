//! Local suggestions for the draft composer.

use std::time::Instant;

use super::App;

impl App {
    /// Bring the local draft suggestion in line with the draft and the setting.
    ///
    /// A changed draft starts a new generation and asks the local provider
    /// again; an unchanged one keeps the answer it has, so a dismiss or an
    /// accepted line stays put until the next edit. The provider reads only the
    /// drafts this editor already holds, and the answer is dropped unless it
    /// names the generation and the exact text it was asked about.
    pub fn sync_suggestions(&mut self) {
        if !self.suggestions_enabled {
            self.suggestions.withdraw();
            return;
        }
        let fingerprint = self.input.fingerprint();
        if self.suggestions.is_synced(fingerprint) {
            return;
        }
        // The cap is checked before the text is built, so a huge draft costs a
        // length read rather than a copy.
        if self.input.char_count() > crate::suggestions::MAX_DRAFT_CHARS {
            self.suggestions.skip(fingerprint);
            return;
        }
        let text = self.input.text();
        let App {
            history, suggestions, ..
        } = self;
        let Some(request) = suggestions.begin(fingerprint, &text) else {
            return;
        };
        let started = Instant::now();
        let suffix = crate::suggestions::local_suffix(&text, history.drafts());
        let elapsed = started.elapsed();
        if let Some(suffix) = suffix {
            suggestions.finish(&request, &suffix, elapsed);
        }
    }

    /// Borrowed ghost suffix for the draft on screen, without allocating.
    pub(crate) fn ghost_suffix(&self) -> Option<&str> {
        if self.prompt.is_some()
            || self.overlay.is_some()
            || self.picker.is_some()
            || self.side.is_some()
            || self.info.is_some()
        {
            return None;
        }
        if !self.suggestions.pending() || !self.input.is_at_end() {
            return None;
        }
        self.suggestions
            .visible_if(|expected| self.input.matches_text(expected))
    }

    /// The ghost suffix the editor draws after the caret, when one applies.
    ///
    /// The suffix belongs to the exact draft it completes, so it is looked up
    /// against the text on screen rather than trusted from the last answer.
    pub fn suggestion_text(&self) -> Option<String> {
        self.ghost_suffix().map(str::to_string)
    }

    /// Accept the suggestion for the draft on screen.
    ///
    /// This is the only place the suffix reaches the input: until here the
    /// draft is exactly what the user typed, and nothing is sent or queued.
    pub(super) fn accept_suggestion(&mut self) -> bool {
        if !self.input.is_at_end() {
            return false;
        }
        let Self {
            input,
            suggestions,
            history,
            ..
        } = self;
        let Some(suffix) = suggestions.accept_suffix(|expected| input.matches_text(expected)) else {
            return false;
        };
        history.reset();
        input.insert_text(&suffix);
        true
    }

    /// Whether a suggestion for the draft on screen can take the next key.
    pub(super) fn suggestion_available(&self) -> bool {
        self.ghost_suffix().is_some()
    }
}

impl App {
    /// The one-line completion hint drawn under the input, if one applies.
    ///
    /// The popup carries the same names with their descriptions, so the hint is
    /// the fallback for a popup the user closed.
    pub fn completion_hint(&self) -> Option<String> {
        let text = self.input.text();
        let completion = self.commands.complete(&text)?;
        // A line that already names the command has nothing left to complete,
        // and naming it again under the draft is noise.
        if completion.insert == text {
            return None;
        }
        Some(completion.matches.join("  "))
    }

    /// Bring the slash popup in line with the draft.
    ///
    /// Called before the keys are read and before a frame is drawn: both need
    /// the matches of the draft that is on screen, not of the one before it.
    pub fn sync_slash(&mut self) {
        // The list only ever offers the first word of a one-line draft, and a
        // message being written is neither. The fingerprint is what says the
        // draft is new: without it this built the whole draft twice on every
        // keystroke, once before the key and once after, to learn nothing.
        let fingerprint = self.input.fingerprint();
        if self.slash.is_synced(fingerprint) {
            return;
        }
        if !self.input.starts_with_slash() || self.input.line_count() != 1 {
            self.slash.clear_for(fingerprint);
            return;
        }
        let text = self.input.text();
        self.slash.sync(&self.commands, &text);
    }
}
