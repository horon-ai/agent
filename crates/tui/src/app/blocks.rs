//! The popup over the draft: what the draft before the caret opens it for,
//! taking its row into the draft, and attaching images.

use super::App;

impl App {
    /// Hash of non-draft state that can change what the slash or mention popup
    /// offers (workspace locality/paths, command registry, model catalog).
    fn slash_context_stamp(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mix_byte = |h: &mut u64, byte: u8| {
            *h ^= u64::from(byte);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        let mix_u64 = |h: &mut u64, value: u64| {
            for byte in value.to_le_bytes() {
                mix_byte(h, byte);
            }
        };
        let mix_opt_str = |h: &mut u64, value: Option<&str>| match value {
            Some(text) => {
                mix_byte(h, 1);
                for &byte in text.as_bytes() {
                    mix_byte(h, byte);
                }
                mix_byte(h, 0xff);
            }
            None => mix_byte(h, 0),
        };
        let flags = u8::from(self.workspace_is_local)
            | (u8::from(self.workspace_known) << 1)
            | (u8::from(self.model_catalog_loaded) << 2);
        mix_byte(&mut hash, flags);
        mix_u64(&mut hash, self.commands.generation());
        mix_u64(&mut hash, self.model_catalog.len() as u64);
        mix_opt_str(&mut hash, self.cwd.as_deref());
        mix_opt_str(&mut hash, self.home.as_deref());
        hash
    }

    /// Bring the slash popup in line with the draft.
    ///
    /// Called before the keys are read and before a frame is drawn: both need
    /// the matches of the draft that is on screen, not of the one before it.
    pub fn sync_slash(&mut self) {
        let revision = self.input.revision();
        let cursor = self.input.cursor();
        let context = self.slash_context_stamp();
        let fingerprint = self.input.fingerprint();
        let slash_synced = self.slash.token().is_some() || self.slash.is_synced(fingerprint);
        if slash_synced && self.input.slash_synced(revision, cursor, context) {
            return;
        }
        let context_changed = self.input.slash_context_changed(context);
        // A skill address or a path mention just before the caret opens its
        // own list wherever it was typed. The token is read from a bounded
        // window before the caret, and the list is only rebuilt when the token
        // changed, so a frame that draws the same draft reads no directory.
        if let Some(token) = self.mention_token() {
            if token.kind != crate::mentions::Kind::Path {
                self.mention_index = None;
            }
            if context_changed || self.slash.token() != Some(&token) {
                let matches = match token.kind {
                    crate::mentions::Kind::Skill => {
                        crate::mentions::skill_matches(&self.commands.skill_entries(), &token)
                    }
                    crate::mentions::Kind::Path => self.path_matches(&token),
                };
                self.slash.sync_token(token, matches);
            }
            self.input.note_slash_synced(revision, cursor, context);
            return;
        }
        self.mention_index = None;
        // The list only ever offers the first word of a one-line draft, and a
        // message being written is neither. The fingerprint is what says the
        // draft is new: without it this built the whole draft twice on every
        // keystroke, once before the key and once after, to learn nothing.
        if !context_changed && self.slash.is_synced(fingerprint) {
            self.input.note_slash_synced(revision, cursor, context);
            return;
        }
        if !self.input.starts_with_slash() || self.input.line_count() != 1 {
            self.slash.clear_for(fingerprint);
            self.input.note_slash_synced(revision, cursor, context);
            return;
        }
        if context_changed {
            let dismissed = !self.slash.is_empty() && !self.slash.is_open();
            if !dismissed {
                self.slash.invalidate();
            }
        }
        let text = self.input.text();
        if let Some((command, typed)) = crate::help::argument(&text)
            && self.sync_argument_popup(&text, command, typed)
        {
            self.input.note_slash_synced(revision, cursor, context);
            return;
        }
        self.slash.sync(&self.commands, &text);
        self.input.note_slash_synced(revision, cursor, context);
    }

    /// Offer the values a command's argument takes, as `/model ` and
    /// `/effort ` are typed. `false` when the command has no list to offer.
    ///
    /// The models are the harness's catalog: when it has not been read, one
    /// request is owed and the list fills in when the answer lands.
    ///
    /// Every list keeps the order its source gives (the catalog, the effort
    /// ladder, the server's usage line); the cursor, never the order, marks the
    /// value in force, and it stays on that value while typing narrows the list.
    fn sync_argument_popup(&mut self, text: &str, command: &str, typed: &str) -> bool {
        use crate::commands::{Entry, Group};
        let row = |name: &str, description: String| Entry {
            name: name.to_string(),
            argument_hint: None,
            description,
            group: Group::Argument,
            shadowed: false,
        };
        let (matches, current): (Vec<Entry>, Option<String>) = match command {
            "model" | "switch" => {
                if !self.model_catalog_loaded {
                    self.catalog_wanted = true;
                    return false;
                }
                let mut scored: Vec<(i32, &str)> = self
                    .model_catalog
                    .iter()
                    .filter_map(|model| {
                        let score = crate::fuzzy::score(typed, model)?;
                        Some((score, model.as_str()))
                    })
                    .collect();
                if scored.is_empty() {
                    return false;
                }
                scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                if let Some(at) = scored.iter().position(|(_, name)| *name == typed) {
                    let exact = scored.remove(at);
                    scored.insert(0, exact);
                }
                let current = self.model_requested.clone().or_else(|| self.model.clone());
                let matches = scored
                    .into_iter()
                    .map(|(_, model)| {
                        let description = if current.as_deref() == Some(model) {
                            "current".to_string()
                        } else if self.model_shortlist.iter().any(|entry| entry == model) {
                            "shortlist".to_string()
                        } else {
                            String::new()
                        };
                        row(model, description)
                    })
                    .collect();
                (matches, current)
            }
            "effort" => {
                let mut scored: Vec<(i32, &str)> = super::effort::LADDER
                    .iter()
                    .filter_map(|&level| {
                        let score = crate::fuzzy::score(typed, level)?;
                        Some((score, level))
                    })
                    .collect();
                if scored.is_empty() {
                    return false;
                }
                scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                if let Some(at) = scored.iter().position(|(_, name)| *name == typed) {
                    let exact = scored.remove(at);
                    scored.insert(0, exact);
                }
                let current = self.effort_requested.clone().or_else(|| self.reasoning_effort.clone());
                let matches = scored
                    .into_iter()
                    .map(|(_, level)| {
                        let mut description = super::effort::describe(level).to_string();
                        if current.as_deref() == Some(level) {
                            description = format!("current, {description}");
                        }
                        row(level, description)
                    })
                    .collect();
                (matches, current)
            }
            other => {
                // A harness command answers its name before a command file
                // does, so the words the server takes are the ones to offer.
                // Another spelling of a word joins the list only once something
                // is typed, so `/memory en` finds `enable` while the bare list
                // stays the usage line.
                let Some(words) = super::argument_values::subcommands(other) else {
                    return false;
                };
                let mut scored: Vec<(i32, &super::argument_values::Word)> = words
                    .iter()
                    .filter(|word| word.same_as.is_none() || !typed.is_empty())
                    .filter_map(|word| {
                        let score = crate::fuzzy::score(typed, word.name)?;
                        Some((score, word))
                    })
                    .collect();
                if scored.is_empty() {
                    return false;
                }
                scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                if let Some(at) = scored.iter().position(|(_, word)| word.name == typed) {
                    let exact = scored.remove(at);
                    scored.insert(0, exact);
                }
                let matches = scored
                    .into_iter()
                    .map(|(_, word)| {
                        let description = match word.same_as {
                            Some(listed) => format!("same as {listed}"),
                            None => word.does.to_string(),
                        };
                        Entry {
                            argument_hint: word.takes.map(str::to_string),
                            ..row(word.name, description)
                        }
                    })
                    .collect();
                (matches, None)
            }
        };
        // The value in force keeps the cursor while the list narrows, so the
        // cursor never leaves it for a first match nobody picked.
        let start = current
            .as_deref()
            .and_then(|current| matches.iter().position(|entry| entry.name == current))
            .unwrap_or(0);
        self.slash.sync_argument(text, command, matches, start);
        true
    }

    /// The model catalog request the argument list is waiting for, sent once.
    pub(crate) fn take_catalog_request(&mut self) -> Option<super::Action> {
        if !self.catalog_wanted || self.model_catalog_loaded || self.catalog_requested || self.disconnected {
            return None;
        }
        self.catalog_requested = true;
        Some(super::Action::Models)
    }

    /// The token before the caret that opens its own list, when this client
    /// may offer one.
    ///
    /// A skill address that is the whole one-line draft is a command line, and
    /// the command list offers it. A path mention needs the folder it names on
    /// this machine: `@` the session's workspace, `~/` the home directory of a
    /// session this client's own daemon runs.
    fn mention_token(&self) -> Option<crate::mentions::Token> {
        let (offset, before, line_start) = self.input.chars_before_cursor(crate::mentions::TOKEN_WINDOW);
        let token = crate::mentions::token_at_chars(before, offset, line_start)?;
        let offered = match (token.kind, token.root) {
            (crate::mentions::Kind::Skill, _) => token.start != 0 || self.input.line_count() != 1,
            (crate::mentions::Kind::Path, crate::mentions::Root::Workspace) => {
                self.workspace_is_local && self.workspace_known && self.cwd.is_some()
            }
            (crate::mentions::Kind::Path, crate::mentions::Root::Home) => {
                self.workspace_is_local && self.home.is_some()
            }
        };
        offered.then_some(token)
    }

    /// The files and folders a path mention offers.
    ///
    /// The workspace is walked once, on the first bare word after `@`, and the
    /// walk is kept while the mention stays open.
    fn path_matches(&mut self, token: &crate::mentions::Token) -> Vec<crate::commands::Entry> {
        let root = match token.root {
            crate::mentions::Root::Workspace => self.cwd.as_deref(),
            crate::mentions::Root::Home => self.home.as_deref(),
        };
        let Some(root) = root.map(std::path::PathBuf::from) else {
            return Vec::new();
        };
        if crate::mentions::searches(token) && self.mention_index.as_ref().is_none_or(|index| index.root() != root) {
            self.mention_index = Some(crate::mentions::Index::build(&root));
        }
        crate::mentions::path_matches(token, &root, self.mention_index.as_ref())
    }

    /// Take the row the popup has selected.
    ///
    /// A command replaces the whole line, so nothing of the old prefix
    /// survives to be sent as an argument the user did not type, and is
    /// followed by a space that closes the popup and leaves the caret where its
    /// arguments go. A skill becomes one more block before the draft instead,
    /// and its typed address leaves the text, wherever in the draft it was
    /// typed. A path replaces the token it completes.
    pub(crate) fn complete_selected(&mut self) -> bool {
        let Some(name) = self.slash.selected_name().map(str::to_string) else {
            return false;
        };
        self.history.reset();
        self.path_cycle = None;
        match self.slash.token().cloned() {
            Some(token) if token.kind == crate::mentions::Kind::Path => {
                let (text, back) = crate::mentions::render(&token, &name);
                // An open quote the token sits in is replaced with it, and a
                // space already after the token is taken by the one the path
                // brings rather than doubled.
                let mut end = token.end;
                if token.quoted && self.input.char_at(end) == Some('"') {
                    end += 1;
                }
                if text.ends_with(' ') && self.input.char_at(end) == Some(' ') {
                    end += 1;
                }
                self.input.replace_range(token.start, end, &text, back);
            }
            Some(token) => {
                if let Some(skill) = name.strip_prefix("skill:") {
                    self.attachments.add_skill(skill);
                }
                // The address leaves the text with one of the spaces around
                // it, so the words on either side stay one space apart.
                let mut end = token.end;
                let space_before = token.start == 0
                    || token
                        .start
                        .checked_sub(1)
                        .and_then(|index| self.input.char_at(index))
                        .is_some_and(char::is_whitespace);
                if space_before && self.input.char_at(end) == Some(' ') {
                    end += 1;
                }
                self.input.replace_range(token.start, end, "", 0);
            }
            None if let Some(command) = self.slash.argument_command().map(str::to_string) => {
                // A word that needs a value after it leaves the caret where
                // that value goes, so `enter` never sends it half finished.
                let more = self.slash.selected_entry().is_some_and(crate::help::needs_value);
                let tail = if more { " " } else { "" };
                self.input.set_text(&format!("/{command} {name}{tail}"));
            }
            None => match name.strip_prefix("skill:") {
                Some(skill) => {
                    self.attachments.add_skill(skill);
                    self.input.clear();
                }
                None => self.input.set_text(&format!("/{name} ")),
            },
        }
        self.sync_slash();
        true
    }

    /// Attach an image to the draft, or say why it could not be.
    pub(crate) fn attach_image(&mut self, image: Result<crate::attachments::Image, crate::attachments::ImageError>) {
        match image {
            Ok(image) => {
                self.attachments.add_image(image);
            }
            Err(message) => self.warn(format!("image: {message}")),
        }
    }
}
