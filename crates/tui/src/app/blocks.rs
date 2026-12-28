//! The popup over the draft: what the draft before the caret opens it for,
//! taking its row into the draft, and attaching images.

use std::hash::{DefaultHasher, Hash, Hasher};

use super::App;

fn rank_arguments<'a, T: Copy>(items: impl Iterator<Item = T>, typed: &str, name_of: impl Fn(T) -> &'a str) -> Vec<T> {
    let mut scored: Vec<(i32, T)> = items
        .filter_map(|item| {
            let score = crate::fuzzy::score(typed, name_of(item))?;
            Some((score, item))
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if let Some(at) = scored.iter().position(|(_, item)| name_of(*item) == typed) {
        let exact = scored.remove(at);
        scored.insert(0, exact);
    }
    scored.into_iter().map(|(_, item)| item).collect()
}

impl App {
    /// Hash of non-draft state that can change what the slash or mention popup
    /// offers (workspace locality/paths, command registry, model/effort state).
    fn slash_context_stamp(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.workspace_is_local.hash(&mut hasher);
        self.workspace_known.hash(&mut hasher);
        self.model_catalog_loaded.hash(&mut hasher);
        self.commands.generation().hash(&mut hasher);
        self.model_catalog_generation.hash(&mut hasher);
        self.model_catalog.len().hash(&mut hasher);
        self.cwd.hash(&mut hasher);
        self.home.hash(&mut hasher);
        self.model_requested.hash(&mut hasher);
        self.model.hash(&mut hasher);
        self.effort_requested.hash(&mut hasher);
        self.reasoning_effort.hash(&mut hasher);
        self.model_shortlist.hash(&mut hasher);
        hasher.finish()
    }

    /// Bring the slash popup in line with the draft.
    ///
    /// Called before the keys are read and before a frame is drawn: both need
    /// the matches of the draft that is on screen, not of the one before it.
    pub fn sync_slash(&mut self) {
        // Keep slash/mention popups hidden while a prompt card owns the keys so
        // `Esc` never fights a visible popup and denies an approval by mistake.
        if self.prompt.is_some() {
            self.mention_index = None;
            self.slash.clear_for(0);
            self.slash.invalidate();
            self.slash.dismiss();
            return;
        }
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
                let catalog = self.model_catalog.iter().map(String::as_str);
                let ranked = rank_arguments(catalog, typed, |name| name);
                if ranked.is_empty() {
                    return false;
                }
                let current = self.model_requested.clone().or_else(|| self.model.clone());
                let matches = ranked
                    .into_iter()
                    .map(|model| {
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
                let ladder = super::effort::LADDER.iter().copied();
                let ranked = rank_arguments(ladder, typed, |level| level);
                if ranked.is_empty() {
                    return false;
                }
                let current = self.effort_requested.clone().or_else(|| self.reasoning_effort.clone());
                let lang = self.language;
                let matches = ranked
                    .into_iter()
                    .map(|level| {
                        let desc = super::effort::describe_in(lang, level);
                        let description = if current.as_deref() == Some(level) {
                            crate::i18n::detail(lang, crate::i18n::DetailKey::EffortCurrentPrefix)
                                .replace("{desc}", desc)
                        } else {
                            desc.to_string()
                        };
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
                let aliases = !typed.is_empty();
                let candidates = words.iter().filter(|word| word.same_as.is_none() || aliases);
                let ranked = rank_arguments(candidates, typed, |word| word.name);
                if ranked.is_empty() {
                    return false;
                }
                let matches = ranked
                    .into_iter()
                    .map(|word| {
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
    /// The workspace is walked once, on the first search, and the walk is kept
    /// while the mention stays open.
    fn path_matches(&mut self, token: &crate::mentions::Token) -> Vec<crate::commands::Entry> {
        let root = match token.root {
            crate::mentions::Root::Workspace => self.cwd.as_deref(),
            crate::mentions::Root::Home => self.home.as_deref(),
        };
        let Some(root) = root.map(std::path::PathBuf::from) else {
            return Vec::new();
        };
        crate::mentions::path_matches(token, &root, &mut self.mention_index, self.language)
    }

    /// Take the row the popup has selected.
    ///
    /// A command replaces the whole line, so nothing of the old prefix
    /// survives to be sent as an argument the user did not type, and is
    /// followed by a space that closes the popup and leaves the caret where its
    /// arguments go. A skill is written as its address in place of the typed
    /// one, wherever in the draft it was typed, and is drawn there as a block.
    /// A path replaces the token it completes.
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
                // The address replaces what was typed of it, the rest of the
                // word under the caret included, and a space already after it
                // is taken by the one the address brings rather than doubled.
                let mut end = token.end;
                while self
                    .input
                    .char_at(end)
                    .is_some_and(|character| !character.is_whitespace())
                {
                    end += 1;
                }
                if self.input.char_at(end) == Some(' ') {
                    end += 1;
                }
                self.input.replace_range(token.start, end, &format!("/{name} "), 0);
            }
            None if let Some(command) = self.slash.argument_command().map(str::to_string) => {
                // A word that needs a value after it leaves the caret where
                // that value goes, so `enter` never sends it half finished.
                let more = self.slash.selected_entry().is_some_and(crate::help::needs_value);
                let tail = if more { " " } else { "" };
                self.input.set_text(&format!("/{command} {name}{tail}"));
            }
            None => self.input.set_text(&format!("/{name} ")),
        }
        self.sync_slash();
        true
    }

    /// Put an image into the draft where the caret is, or say why it could
    /// not be.
    pub(crate) fn attach_image(&mut self, image: Result<crate::attachments::Image, crate::attachments::ImageError>) {
        match image.map(|image| self.attachments.attach_image(image)) {
            Ok(Some(anchor)) => self.insert_attachment(anchor),
            Ok(None) => self.warn(crate::i18n::session(
                self.language,
                crate::i18n::SessionKey::ImageCapReached,
            )),
            Err(message) => self.warn(format!("image: {message}")),
        }
    }

    /// Put a long paste into the draft where the caret is, as one chip.
    pub(crate) fn attach_text(&mut self, text: String) {
        match self.attachments.attach_text(text) {
            Some(anchor) => self.insert_attachment(anchor),
            None => self.warn(crate::i18n::session(
                self.language,
                crate::i18n::SessionKey::PasteCapReached,
            )),
        }
    }

    /// An attachment's chip at the caret with one space after it, as omp puts
    /// one in, so the next word does not run into it.
    fn insert_attachment(&mut self, anchor: char) {
        self.history.reset();
        self.input.insert_text(&format!("{anchor} "));
    }

    /// The line a send writes for the typed draft.
    ///
    /// The harness reads a skill from the start of the line only, so every
    /// listed skill address the draft holds is written there, in the order it
    /// was typed, followed by the rest of the text, attachment chips staying
    /// where they were put. A draft without a listed skill is sent exactly as
    /// typed, and so is one that is another command; a composed line drops the
    /// whitespace around it, as the resolver would.
    pub(crate) fn compose_draft(&mut self, typed: String) -> String {
        let Some((skills, rest)) = self.commands.take_skills(&typed) else {
            return typed;
        };
        let mut parts: Vec<String> = skills.iter().map(|skill| format!("/skill:{skill}")).collect();
        let rest = rest.trim();
        if !rest.is_empty() {
            parts.push(rest.to_string());
        }
        parts.join(" ")
    }

    /// Take the skill block that ends at the caret off the draft as one, the
    /// way `backspace` takes an image block off. `false` when the caret does
    /// not sit right after a listed address.
    ///
    /// The caret's whole line is read, as the frame reads it to draw the
    /// blocks, so only a block drawn as ending at the caret goes: the caret
    /// inside `/skill:demo-review` after `demo`, or before a letter that
    /// follows `/skill:demo`, takes one character as anywhere else.
    pub(crate) fn remove_skill_before_caret(&mut self) -> bool {
        let cursor = self.input.cursor();
        let (line_start, line) = self.input.line_chars(self.input.line_of_cursor());
        let Some(block) = self
            .commands
            .skill_addresses(line, true)
            .into_iter()
            .find(|range| line_start + range.end == cursor)
        else {
            return false;
        };
        if !skills_apply(&self.input, &self.commands) {
            return false;
        }
        self.input
            .replace_range(line_start + block.start, line_start + block.end, "", 0);
        true
    }
}

/// Whether the skill addresses in the draft are blocks: not when the draft is
/// another command, which is sent as typed. Only the draft's first characters
/// after its leading whitespace are read.
pub(crate) fn skills_apply(input: &crate::input::Input, commands: &crate::commands::Registry) -> bool {
    let mut first = 0;
    while input.char_at(first).is_some_and(char::is_whitespace) {
        first += 1;
    }
    let head: Vec<char> = (first..first + commands.head_len())
        .map_while(|index| input.char_at(index))
        .collect();
    commands.skills_apply(&head)
}
