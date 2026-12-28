//! Vim keys for the draft, on with `editor.vim = true`.
//!
//! The mode decides what a letter does; the draft stays the editor's
//! ([`Input`]). Keys with a modifier, the arrows and `enter` are never taken, so
//! every binding of the client keeps working in every mode, and `enter` sends
//! from all of them. `esc` first ends what Vim is doing. With nothing left to
//! end it is the client's own key again and stops the running turn.
//!
//! Positions are handed to the editor, which moves them to the start of the
//! character on screen: no command can split a letter from its accent, and an
//! attachment, one character of the draft, is deleted, copied or kept whole.

pub(crate) mod caret;
mod motion;
mod parse;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::input::Input;
use motion::{Kind, Reach, exclusive, first_text, inclusive, line_end, line_start};
use parse::{Command, Motion, Parsed, Target, Verb};

/// Changes `u` can take back.
const UNDO_KEPT: usize = 200;
/// Longer than any command, so a stuck key cannot collect a count forever.
const PENDING_KEPT: usize = 24;
/// Cells one `>` moves a line, as wide as the editor makes a tab.
const INDENT: usize = 4;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Insert,
    Normal,
    Visual,
    VisualLine,
}

/// What became of a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Taken,
    /// The key is not Vim's; the client handles it as without Vim.
    Passed,
    /// `k` on the first line and `j` on the last one.
    HistoryPrevious,
    HistoryNext,
    /// `/`.
    HistorySearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    text: Vec<char>,
    caret: usize,
}

impl Snapshot {
    fn of(input: &Input) -> Self {
        Self {
            text: input.chars().to_vec(),
            caret: input.cursor(),
        }
    }
}

/// How much a change over a selection covered, so `.` can cover as much again.
#[derive(Debug, Clone, Copy)]
struct Extent {
    mode: Mode,
    /// Lines or characters after the first.
    more: usize,
}

/// A change `.` repeats.
#[derive(Debug, Clone)]
struct Change {
    command: Command,
    over: Option<Extent>,
    /// What was typed when the command opened insert mode.
    typed: Vec<char>,
}

/// One stay in insert mode.
#[derive(Debug, Clone)]
struct Typing {
    before: Snapshot,
    /// The draft and the caret when typing began, to find what was typed.
    base: Snapshot,
    change: Option<Change>,
}

/// The characters an operator takes, without the one at `end`.
#[derive(Debug, Clone, Copy)]
struct Range {
    start: usize,
    end: usize,
    /// Whole lines, whose last line break is not part of the range.
    lines: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Vim {
    enabled: bool,
    mode: Mode,
    /// The keys of the command being typed.
    pending: Vec<char>,
    typing: Option<Typing>,
    /// The other end of the selection.
    anchor: usize,
    /// The column `j` and `k` aim for over shorter lines.
    column: Option<u16>,
    found: Option<(char, char)>,
    register: Vec<char>,
    register_lines: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last: Option<Change>,
    /// The draft before something other than Vim may change it.
    watched: Option<Snapshot>,
}

impl Vim {
    /// Turn the keys on or off; off leaves a plain editor behind.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            *self = Self {
                enabled,
                ..Self::default()
            };
        }
    }

    /// Start over in insert mode, for the draft after a sent one. What was
    /// copied and the change `.` repeats stay.
    pub fn begin_draft(&mut self) {
        self.mode = Mode::Insert;
        self.typing = None;
        self.pending.clear();
        self.undo.clear();
        self.redo.clear();
        self.watched = None;
    }

    /// Remember the draft before a paste or another key of the client, so `u`
    /// takes that change back too. [`Self::settle`] follows it.
    pub fn watch(&mut self, input: &Input) {
        if self.enabled && self.mode != Mode::Insert {
            self.watched = Some(Snapshot::of(input));
        }
    }

    /// What the dock shows: the mode, and the command typed so far.
    pub fn label(&self) -> Option<String> {
        let mode = match self.mode {
            _ if !self.enabled => return None,
            Mode::Insert => "INSERT",
            Mode::Normal => "NORMAL",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        };
        let pending: String = self.pending.iter().collect();
        Some(if pending.is_empty() {
            mode.to_string()
        } else {
            format!("{mode} {pending}")
        })
    }

    /// Whether the caret is drawn as a block; `None` leaves the terminal's own.
    pub fn block_caret(&self) -> Option<bool> {
        self.enabled.then_some(self.mode != Mode::Insert)
    }

    /// Whether plain character keys insert into the draft rather than running
    /// Vim Normal/Visual commands.
    pub(crate) fn is_inserting(&self) -> bool {
        !self.enabled || self.mode == Mode::Insert
    }

    /// The characters of the selection, for the frame to mark.
    pub fn selection(&self, input: &Input) -> Option<(usize, usize)> {
        matches!(self.mode, Mode::Visual | Mode::VisualLine).then(|| {
            let range = self.selected(input, false);
            // A marked line shows its break, so an empty one is visible.
            (range.start, if range.lines { range.end + 1 } else { range.end })
        })
    }

    /// Outside insert mode the caret stands on a character, not after the last
    /// one; only a selection may reach the line break. Anything that moves it
    /// without Vim is followed by this.
    pub fn settle(&mut self, input: &mut Input) {
        if !self.enabled || self.mode == Mode::Insert {
            return;
        }
        if let Some(before) = self.watched.take()
            && before.text != input.chars()
        {
            self.remember(before);
        }
        let caret = input.cursor();
        let last = input.char_count();
        if self.mode == Mode::Visual && caret < last {
            return;
        }
        if caret > line_start(input.chars(), caret) && caret == line_end(input.chars(), caret) {
            input.move_to(caret - 1);
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, input: &mut Input) -> Reply {
        if !self.enabled {
            return Reply::Passed;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        // Terminals that report every key by itself send `ctrl+[` for `esc`.
        let escape =
            (key.code == KeyCode::Esc && key.modifiers.is_empty()) || (control && key.code == KeyCode::Char('['));
        if self.mode == Mode::Insert {
            if escape {
                self.stop_typing(input);
                return Reply::Taken;
            }
            if self.typing.is_none() {
                self.type_from(input, Snapshot::of(input), None);
            }
            return Reply::Passed;
        }
        // An editor or a recalled draft may have left the caret past the end.
        self.settle(input);
        if escape {
            if self.pending.is_empty() && self.mode == Mode::Normal {
                return Reply::Passed;
            }
            self.pending.clear();
            self.mode = Mode::Normal;
            self.settle(input);
            return Reply::Taken;
        }
        let plain = !key.modifiers.intersects(!KeyModifiers::SHIFT);
        let letter = match key.code {
            KeyCode::Char('r') if control && self.pending.is_empty() => {
                self.redo(input);
                return Reply::Taken;
            }
            KeyCode::Char(letter) if plain && !crate::anchor::is_reserved(letter) => letter,
            KeyCode::Backspace if plain && self.pending.is_empty() => 'h',
            KeyCode::Delete if plain && self.pending.is_empty() => 'x',
            // A half-typed command ends here. `enter` ends it without sending.
            code => {
                let half = !self.pending.is_empty();
                self.pending.clear();
                if half && matches!(code, KeyCode::Enter | KeyCode::Backspace | KeyCode::Delete) {
                    return Reply::Taken;
                }
                self.watch(input);
                return Reply::Passed;
            }
        };
        if self.pending.is_empty() && self.mode == Mode::Normal {
            let line = input.line_of_cursor();
            match letter {
                '/' => return Reply::HistorySearch,
                'k' if line == 0 => return Reply::HistoryPrevious,
                'j' if line + 1 == input.line_count() => return Reply::HistoryNext,
                _ => {}
            }
        }
        self.pending.push(letter);
        match parse::parse(&self.pending, self.mode != Mode::Normal) {
            Parsed::More if self.pending.len() < PENDING_KEPT => {}
            Parsed::More | Parsed::Unknown => self.pending.clear(),
            Parsed::Ready(command) => {
                self.pending.clear();
                self.run(command, input);
                self.settle(input);
            }
        }
        Reply::Taken
    }

    fn run(&mut self, command: Command, input: &mut Input) {
        let vertical = matches!(command.verb, Verb::Move(Motion::Key('j' | 'k')));
        if !vertical {
            self.column = None;
        }
        let selecting = self.mode != Mode::Normal;
        match command.verb {
            Verb::Move(motion) => {
                if vertical && self.column.is_none() {
                    self.column = Some(input.cursor_column());
                }
                let caret = input.cursor();
                if let Some(reach) = self.reach(input, motion, command.count, None) {
                    input.move_to(reach.to);
                    // A word can start inside what the screen shows as one
                    // character, such as a keycap; `w` goes past it.
                    let stuck = reach.to > caret && input.cursor() == caret;
                    if stuck && matches!(motion, Motion::Key('w' | 'W')) {
                        input.move_to(input.cluster_end(caret));
                    }
                }
                if motion == Motion::Key('$') {
                    self.column = Some(u16::MAX);
                }
            }
            Verb::Select(object) => {
                let (text, caret, count) = (input.chars(), input.cursor(), command.count.unwrap_or(1));
                let grown = (selecting && self.anchor < caret)
                    .then(|| motion::wider(text, self.anchor, input.cluster_end(caret), object, count))
                    .flatten();
                if let Some((start, end)) = grown.or_else(|| motion::object(text, caret, object, count))
                    && end > start
                {
                    self.anchor = start;
                    self.mode = Mode::Visual;
                    input.move_to(end - 1);
                }
            }
            Verb::Plain(key @ ('v' | 'V')) => {
                let mode = if key == 'v' { Mode::Visual } else { Mode::VisualLine };
                if !selecting {
                    self.anchor = input.cursor();
                }
                self.mode = if self.mode == mode { Mode::Normal } else { mode };
            }
            Verb::Plain('o') if selecting => {
                let caret = input.cursor();
                input.move_to(self.anchor.min(input.char_count()));
                self.anchor = caret;
            }
            Verb::Plain('u') => self.undo(input),
            Verb::Plain('.') => self.repeat(command.count, input),
            _ => self.change(command, input),
        }
    }

    /// Run a command that may change the draft, and remember it for `u` and `.`.
    fn change(&mut self, command: Command, input: &mut Input) {
        let mut before = Snapshot::of(input);
        let over = (self.mode != Mode::Normal).then(|| self.extent(input));
        let done = Change {
            command,
            over,
            typed: Vec::new(),
        };
        let types = match command.verb {
            Verb::Operate(operator, target) => {
                let Some(range) = self.range(input, operator, target, command.count) else {
                    return;
                };
                self.mode = Mode::Normal;
                // Nothing to take leaves what was copied alone.
                if range.start == range.end && !range.lines && !matches!(operator, 'c' | 'p' | 'P') {
                    return;
                }
                self.operate(operator, range, command.count, input);
                if operator == 'y' {
                    return;
                }
                operator == 'c'
            }
            Verb::Replace(letter) => {
                self.replace(letter, command.count.unwrap_or(1), input);
                self.mode = Mode::Normal;
                false
            }
            Verb::Plain(key @ ('i' | 'a' | 'I' | 'A' | 'o' | 'O')) => {
                open(key, input);
                // `u` goes back to where the typing began, as in Vim.
                if !matches!(key, 'o' | 'O') {
                    before.caret = input.cursor();
                }
                true
            }
            Verb::Plain(key) => {
                match key {
                    'p' | 'P' => self.put(key == 'P', command.count.unwrap_or(1), input),
                    'J' => join(command.count.unwrap_or(2).max(2) - 1, input),
                    _ => swap_case(command.count.unwrap_or(1), input),
                }
                false
            }
            Verb::Move(_) | Verb::Select(_) => return,
        };
        if types {
            self.type_from(input, before, Some(done));
        } else if before.text != input.chars() {
            self.remember(before);
            self.last = Some(done);
        }
    }

    fn remember(&mut self, before: Snapshot) {
        self.redo.clear();
        if self.undo.len() == UNDO_KEPT {
            self.undo.remove(0);
        }
        self.undo.push(before);
    }

    fn undo(&mut self, input: &mut Input) {
        if let Some(earlier) = self.undo.pop() {
            self.redo.push(Snapshot::of(input));
            restore(&earlier, input);
        }
    }

    fn redo(&mut self, input: &mut Input) {
        if let Some(later) = self.redo.pop() {
            // The caret goes where the change was, which is where the state
            // before it had the caret.
            let now = Snapshot::of(input);
            let caret = now.caret;
            self.undo.push(now);
            restore(&later, input);
            input.move_to(caret.min(input.char_count()));
            self.settle(input);
        }
    }

    fn type_from(&mut self, input: &Input, before: Snapshot, change: Option<Change>) {
        self.mode = Mode::Insert;
        self.typing = Some(Typing {
            before,
            base: Snapshot::of(input),
            change,
        });
    }

    /// Leave insert mode: one step for `u`, and the typed text for `.`.
    fn stop_typing(&mut self, input: &mut Input) {
        self.mode = Mode::Normal;
        if let Some(typing) = self.typing.take() {
            if typing.before.text != input.chars() {
                self.remember(typing.before);
            }
            if let Some(mut change) = typing.change {
                change.typed = typed(&typing.base, input.chars());
                self.last = Some(change);
            }
        }
        let caret = input.cursor();
        if caret > line_start(input.chars(), caret) {
            input.move_to(caret - 1);
        }
    }

    fn repeat(&mut self, count: Option<usize>, input: &mut Input) {
        let Some(mut change) = self.last.clone() else { return };
        // A new count replaces the old one from here on, as in Vim.
        if count.is_some() {
            change.command.count = count;
        }
        if let Some(over) = change.over {
            self.anchor = input.cursor();
            self.mode = over.mode;
            let to = match over.mode {
                Mode::VisualLine => lines_below(input.chars(), self.anchor, over.more),
                _ => (self.anchor + over.more).min(line_end(input.chars(), self.anchor).saturating_sub(1)),
            };
            input.move_to(to.max(self.anchor));
        }
        self.change(change.command, input);
        if self.mode == Mode::Insert {
            let caret = input.cursor();
            input.edit(caret, caret, &change.typed);
            self.stop_typing(input);
        }
        self.mode = Mode::Normal;
    }

    fn extent(&self, input: &Input) -> Extent {
        let range = self.selected(input, self.mode == Mode::VisualLine);
        let covered = &input.chars()[range.start..range.end];
        let more = if range.lines {
            covered.iter().filter(|c| **c == '\n').count()
        } else {
            covered.len().saturating_sub(1)
        };
        Extent { mode: self.mode, more }
    }

    fn selected(&self, input: &Input, lines: bool) -> Range {
        let text = input.chars();
        let anchor = self.anchor.min(text.len());
        let (first, last) = (anchor.min(input.cursor()), anchor.max(input.cursor()));
        if lines || self.mode == Mode::VisualLine {
            return Range {
                start: line_start(text, first),
                end: line_end(text, last),
                lines: true,
            };
        }
        Range {
            start: input.cluster_start(first),
            end: input.cluster_end(last),
            lines: false,
        }
    }

    /// Where `motion` ends. `None` when there is nothing to go to, which leaves
    /// the draft alone whatever operator waits for it.
    fn reach(&mut self, input: &Input, motion: Motion, count: Option<usize>, operator: Option<char>) -> Option<Reach> {
        let text = input.chars();
        let from = input.cursor();
        let times = count.unwrap_or(1);
        let line = input.line_of_cursor();
        let last_line = input.line_count() - 1;
        let to_line = |line: usize| Reach {
            to: first_text(text, input.line_chars(line).0),
            kind: Kind::Lines,
        };
        let again =
            |step: fn(&[char], usize, bool) -> usize, big: bool| (0..times).fold(from, |at, _| step(text, at, big));
        let key = match motion {
            Motion::Top => return Some(to_line(count.unwrap_or(1).min(last_line + 1) - 1)),
            Motion::Find(key, target) => {
                self.found = Some((key, target));
                return motion::find(text, from, key, target, times, false);
            }
            Motion::Key(key) => key,
        };
        Some(match key {
            'h' => {
                let start = line_start(text, from);
                exclusive((0..times).fold(from, |at, _| if at > start { input.cluster_start(at - 1) } else { at }))
            }
            'l' | ' ' => {
                let end = line_end(text, from);
                exclusive((0..times).fold(from, |at, _| if at < end { input.cluster_end(at) } else { at }))
            }
            'j' | 'k' => {
                let target = if key == 'j' {
                    (line + times).min(last_line)
                } else {
                    line.saturating_sub(times)
                };
                if target == line {
                    return None;
                }
                let column = self.column.unwrap_or_else(|| input.cursor_column());
                Reach {
                    to: input.at_column(target, column),
                    kind: Kind::Lines,
                }
            }
            '0' => exclusive(line_start(text, from)),
            '^' => exclusive(first_text(text, from)),
            // Up to the last character: a line break is not part of the line.
            '$' => match line_end(text, lines_below(text, from, times - 1)) {
                end if end > from => inclusive(end - 1),
                end => exclusive(end),
            },
            'G' => to_line(count.map_or(last_line, |line| line.min(last_line + 1) - 1)),
            'w' | 'W' => {
                let big = key == 'W';
                let on_word = text.get(from).is_some_and(|c| !c.is_whitespace());
                if operator == Some('c') && on_word {
                    // `cw` changes the word, not the space after it.
                    let first = motion::run_end(text, from, big);
                    return Some(inclusive(
                        (1..times).fold(first, |at, _| motion::word_end(text, at, big)),
                    ));
                }
                let to = again(motion::next_word, big);
                exclusive(if operator.is_some() {
                    within_line(text, from, to)
                } else {
                    to
                })
            }
            'b' | 'B' => exclusive(again(motion::previous_word, key == 'B')),
            'e' | 'E' => inclusive(again(motion::word_end, key == 'E')),
            '}' => exclusive((0..times).fold(from, |at, _| motion::next_paragraph(text, at))),
            '{' => exclusive((0..times).fold(from, |at, _| motion::previous_paragraph(text, at))),
            '%' => inclusive(motion::partner(text, from)?),
            ';' | ',' => {
                let (key, target) = self.found?;
                let key = match (key, key.is_lowercase()) {
                    _ if motion == Motion::Key(';') => key,
                    (key, true) => key.to_ascii_uppercase(),
                    (key, false) => key.to_ascii_lowercase(),
                };
                return motion::find(text, from, key, target, times, true);
            }
            _ => return None,
        })
    }

    fn range(&mut self, input: &Input, operator: char, target: Target, count: Option<usize>) -> Option<Range> {
        let caret = input.cursor();
        // Whole characters only, whatever a motion found inside one.
        let characters = |start: usize, end: usize| Range {
            start: input.cluster_start(start),
            end: if input.cluster_start(end) == end {
                end
            } else {
                input.cluster_end(end)
            },
            lines: false,
        };
        let reach = match target {
            // These work on lines, whatever part of them is selected.
            Target::Selection { lines } => {
                let lines = lines || matches!(operator, '<' | '>' | 'J');
                return Some(self.selected(input, lines));
            }
            Target::Object(object) => {
                let (start, end) = motion::object(input.chars(), caret, object, count.unwrap_or(1))?;
                let text = input.chars();
                // A bracket on a line of its own leaves whole lines between.
                if end > start && line_start(text, end) == end && start <= first_text(text, start) {
                    return Some(Range {
                        start: line_start(text, start),
                        end: end - 1,
                        lines: true,
                    });
                }
                return Some(characters(start, end));
            }
            Target::Lines => {
                let more = count.unwrap_or(1) - 1;
                if more > 0 && input.line_of_cursor() + 1 == input.line_count() {
                    return None;
                }
                Reach {
                    to: lines_below(input.chars(), caret, more),
                    kind: Kind::Lines,
                }
            }
            Target::Motion(motion) => self.reach(input, motion, count, Some(operator))?,
        };
        let text = input.chars();
        let (start, end) = (caret.min(reach.to), caret.max(reach.to));
        let whole = |start: usize, end: usize| Range {
            start: line_start(text, start),
            end: line_end(text, end),
            lines: true,
        };
        Some(match reach.kind {
            Kind::Lines => whole(start, end),
            Kind::Inclusive => characters(start, input.cluster_end(end)),
            // Up to the start of a line means up to the end of the one before,
            // and from the first text of a line it means whole lines.
            Kind::Exclusive if end > start && line_start(text, end) == end => {
                if start <= first_text(text, start) {
                    whole(start, end - 1)
                } else {
                    characters(start, end - 1)
                }
            }
            Kind::Exclusive => characters(start, end),
        })
    }

    fn operate(&mut self, operator: char, range: Range, count: Option<usize>, input: &mut Input) {
        let Range { start, end, lines } = range;
        match operator {
            'y' => {
                self.keep(range, input);
                // The caret goes to the start of what was copied, and stays in
                // its column when that is whole lines.
                let caret = input.cursor();
                if !lines {
                    input.move_to(start);
                } else if caret > line_end(input.chars(), start) {
                    let column = input.cursor_column();
                    input.move_to(start);
                    input.move_to(input.at_column(input.line_of_cursor(), column));
                }
            }
            'd' => {
                self.keep(range, input);
                if !lines {
                    input.edit(start, end, &[]);
                    input.move_to(start);
                    return;
                }
                // A line leaves with its break, the last one with the break
                // before it.
                let last = end == input.char_count();
                let (from, to) = if last {
                    (start.saturating_sub(1), end)
                } else {
                    (start, end + 1)
                };
                input.edit(from, to, &[]);
                let at = line_start(input.chars(), from.min(input.char_count()));
                input.move_to(first_text(input.chars(), at));
            }
            'c' => {
                self.keep(range, input);
                input.edit(start, end, &[]);
            }
            '<' | '>' => shift(range, operator == '>', input),
            'J' => {
                let breaks = input.chars()[start..end].iter().filter(|c| **c == '\n').count();
                if breaks == 0 && end == input.char_count() {
                    return;
                }
                input.move_to(start);
                join(breaks.max(1), input);
            }
            'p' | 'P' => {
                let (register, whole) = (self.register.clone(), self.register_lines);
                // `P` leaves the copy as it was, so it can replace again.
                if operator == 'p' {
                    self.keep(range, input);
                }
                put_over(range, &register, whole, count.unwrap_or(1), input);
            }
            _ => {
                let swapped: Vec<char> = input.chars()[start..end].iter().map(|c| cased(*c, operator)).collect();
                input.edit(start, end, &swapped);
                input.move_to(start);
            }
        }
    }

    fn keep(&mut self, range: Range, input: &Input) {
        self.register = input.chars()[range.start..range.end].to_vec();
        self.register_lines = range.lines;
    }

    fn replace(&mut self, letter: char, count: usize, input: &mut Input) {
        if self.mode != Mode::Normal {
            let range = self.selected(input, false);
            let mut changed = Vec::with_capacity(range.end - range.start);
            let mut at = range.start;
            while at < range.end {
                changed.push(if input.chars()[at] == '\n' { '\n' } else { letter });
                at = input.cluster_end(at);
            }
            input.edit(range.start, range.end, &changed);
            input.move_to(range.start);
            return;
        }
        let (start, line) = (input.cursor(), line_end(input.chars(), input.cursor()));
        let mut end = start;
        for _ in 0..count {
            // Vim replaces nothing when the line is shorter than the count.
            if end >= line {
                return;
            }
            end = input.cluster_end(end);
        }
        input.edit(start, end, &vec![letter; count]);
        input.move_to(start + count - 1);
    }

    fn put(&mut self, before: bool, count: usize, input: &mut Input) {
        let text = fresh(&self.register, input.chars());
        if text.is_empty() && !self.register_lines {
            return;
        }
        let caret = input.cursor();
        if self.register_lines {
            let at = if before {
                line_start(input.chars(), caret)
            } else {
                line_end(input.chars(), caret)
            };
            let mut lines = Vec::with_capacity((text.len() + 1) * count);
            for _ in 0..count {
                if before {
                    lines.extend(&text);
                    lines.push('\n');
                } else {
                    lines.push('\n');
                    lines.extend(&text);
                }
            }
            input.edit(at, at, &lines);
            input.move_to(first_text(input.chars(), if before { at } else { at + 1 }));
            return;
        }
        let empty = line_start(input.chars(), caret) == line_end(input.chars(), caret);
        let at = if before || empty {
            caret
        } else {
            input.cluster_end(caret)
        };
        let text = text.repeat(count);
        input.edit(at, at, &text);
        input.move_to(if text.contains(&'\n') { at } else { at + text.len() - 1 });
    }
}

/// Replace a selection with what was copied before it was selected.
fn put_over(range: Range, register: &[char], whole: bool, count: usize, input: &mut Input) {
    let Range { start, end, lines } = range;
    input.edit(start, end, &[]);
    let copy = fresh(register, input.chars());
    let between: &[char] = if whole { &['\n'] } else { &[] };
    let mut text = vec![copy.as_slice(); count].join(between);
    // Whole lines stay lines of their own inside a line.
    if whole && !lines {
        text.insert(0, '\n');
        text.push('\n');
    }
    input.edit(start, start, &text);
    input.move_to(if whole && !lines {
        start + 1
    } else if whole || lines || text.contains(&'\n') {
        start
    } else {
        (start + text.len()).saturating_sub(1).max(start)
    });
}

/// `text` without the attachments the draft still holds: one stands for one
/// file, and a second chip for it would be a copy nobody attached.
fn fresh(text: &[char], draft: &[char]) -> Vec<char> {
    text.iter()
        .copied()
        .filter(|c| crate::anchor::decode(*c).is_none() || !draft.contains(c))
        .collect()
}

fn restore(snapshot: &Snapshot, input: &mut Input) {
    input.edit(0, input.char_count(), &snapshot.text);
    input.move_to(snapshot.caret);
}

/// What was typed at the caret of `base`, when the rest of the draft is as it was.
fn typed(base: &Snapshot, now: &[char]) -> Vec<char> {
    let (before, after) = base.text.split_at(base.caret);
    let unchanged = now.len() >= base.text.len() && now.starts_with(before) && now.ends_with(after);
    if unchanged {
        now[before.len()..now.len() - after.len()].to_vec()
    } else {
        Vec::new()
    }
}

/// The start of the line `more` lines below, or of the last one.
fn lines_below(text: &[char], from: usize, more: usize) -> usize {
    (0..more).fold(from, |at, _| {
        let end = line_end(text, at);
        if end < text.len() { end + 1 } else { at }
    })
}

/// `dw` on the last word of a line ends with the line.
fn within_line(text: &[char], from: usize, to: usize) -> usize {
    let blanks = text[from..to].iter().rev().take_while(|c| c.is_whitespace()).count();
    (to - blanks..to).find(|index| text[*index] == '\n').unwrap_or(to)
}

/// Place the caret for `i`, `a`, `I`, `A`, `o` or `O`.
fn open(key: char, input: &mut Input) {
    let caret = input.cursor();
    let (start, end) = (line_start(input.chars(), caret), line_end(input.chars(), caret));
    match key {
        'a' if caret < end => input.move_to(input.cluster_end(caret)),
        'I' => input.move_to(first_text(input.chars(), caret)),
        'A' => input.move_to(end),
        'o' => input.edit(end, end, &['\n']),
        'O' => {
            input.edit(start, start, &['\n']);
            input.move_to(start);
        }
        _ => {}
    }
}

/// Join `times` lines to the caret's, with one space where Vim puts one.
fn join(times: usize, input: &mut Input) {
    for _ in 0..times {
        let text = input.chars();
        let end = line_end(text, input.cursor());
        if end == text.len() {
            return;
        }
        let next = first_text(text, end + 1);
        let spaced = end == 0 || text[end - 1].is_whitespace() || next == line_end(text, end + 1) || text[next] == ')';
        let between: &[char] = if spaced { &[] } else { &[' '] };
        input.edit(end, next, between);
        input.move_to(end);
    }
}

fn swap_case(count: usize, input: &mut Input) {
    let start = input.cursor();
    let line = line_end(input.chars(), start);
    let end = (0..count).fold(start, |at, _| if at < line { input.cluster_end(at) } else { at });
    let swapped: Vec<char> = input.chars()[start..end].iter().map(|c| cased(*c, '~')).collect();
    input.edit(start, end, &swapped);
}

/// `c` in the case `~`, `u` or `U` gives it. A letter whose other case is more
/// than one character stays.
fn cased(c: char, operator: char) -> char {
    fn only(mut cases: impl Iterator<Item = char>) -> Option<char> {
        let first = cases.next();
        if cases.next().is_none() { first } else { None }
    }
    let other = if operator == 'U' || (operator == '~' && c.is_lowercase()) {
        only(c.to_uppercase())
    } else {
        only(c.to_lowercase())
    };
    other.unwrap_or(c)
}

/// Indent the lines of `range`, or take one step of their indent away.
fn shift(range: Range, right: bool, input: &mut Input) {
    let first = line_start(input.chars(), range.start);
    let mut at = first;
    let mut lines = input.chars()[range.start..range.end]
        .iter()
        .filter(|c| **c == '\n')
        .count()
        + 1;
    while lines > 0 {
        let text = input.chars();
        let end = line_end(text, at);
        if right && end > at {
            input.edit(at, at, &[' '; INDENT]);
        } else if !right {
            let blanks = text[at..end]
                .iter()
                .take(INDENT)
                .take_while(|c| c.is_whitespace())
                .count();
            input.edit(at, at + blanks, &[]);
        }
        at = line_end(input.chars(), at) + 1;
        lines -= 1;
    }
    input.move_to(first_text(input.chars(), first));
}

#[cfg(test)]
mod tests;
