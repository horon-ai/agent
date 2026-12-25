//! Glyph presets for the few marks the interface draws.
//!
//! A theme may name a preset, and the `symbols` setting overrides it, so a
//! terminal without a Nerd Font can still choose plain ASCII. Every mark is a
//! `&'static str` because the set is fixed at compile time.

/// A named glyph set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolPreset {
    /// The default: single-column Unicode marks.
    Unicode,
    /// Private-use Nerd Font glyphs.
    Nerd,
    /// Plain ASCII, for terminals without Unicode.
    Ascii,
}

impl SymbolPreset {
    /// Parse a settings or theme value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unicode" => Some(Self::Unicode),
            "nerd" => Some(Self::Nerd),
            "ascii" => Some(Self::Ascii),
            _ => None,
        }
    }

    /// The name the settings registry and theme files use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unicode => "unicode",
            Self::Nerd => "nerd",
            Self::Ascii => "ascii",
        }
    }

    /// The marks of this preset.
    pub fn symbols(self) -> Symbols {
        match self {
            Self::Unicode => Symbols {
                bullet: "•",
                tool_running: "◐",
                tool_done: "✓",
                tool_error: "✕",
                prompt_marker: "❯",
                value_marker: "▸",
                more_below: "↓",
                separator: "·",
                quote: "│",
                rule: "─",
                bar_full: "█",
                bar_empty: "░",
                spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
                border: Border::ROUNDED,
                tool_preparing: "◌",
                tool_waiting: "◷",
                tool_denied: "⊘",
                tool_cancelled: "⊠",
                tool_ended: "⊖",
                warning: "▲",
                info: "•",
                rail: "▌",
                rail_thin: "▏",
                tree_mid: "├─",
                tree_last: "└─",
                ellipsis: "…",
                more_above: "↑",
                scroll_thumb: "┃",
                scroll_track: "│",
                check_on: "☑",
                check_off: "☐",
                todo_pending: "○",
                todo_cancelled: "⊘",
                todo_blocked: "▲",
                progress_full: "━",
                progress_empty: "─",
                thinking: "◇",
                brand: "◆",
                image: "📷",
                file: "📄",
                arrow: "→",
                tokens_in: "↑",
                tokens_out: "↓",
                tokens_total: "Σ",
                tokens_cache: "⚡",
                branch: "⑂ ",
            },
            Self::Nerd => Symbols {
                bullet: "\u{f111}",
                tool_running: "\u{f110}",
                tool_done: "\u{f00c}",
                tool_error: "\u{f00d}",
                prompt_marker: "\u{f054}",
                value_marker: "\u{f0da}",
                more_below: "\u{f063}",
                separator: "\u{e0b1}",
                quote: "\u{2502}",
                rule: "\u{2500}",
                bar_full: "\u{2588}",
                bar_empty: "\u{2591}",
                spinner: &[
                    "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}",
                    "\u{2807}", "\u{280f}",
                ],
                border: Border::ROUNDED,
                tool_preparing: "\u{f017}",
                tool_waiting: "\u{f04c}",
                tool_denied: "\u{f05e}",
                tool_cancelled: "\u{f04d}",
                tool_ended: "\u{f056}",
                warning: "\u{f071}",
                info: "\u{f05a}",
                rail: "\u{258c}",
                rail_thin: "\u{258f}",
                tree_mid: "\u{251c}\u{2500}",
                tree_last: "\u{2514}\u{2500}",
                ellipsis: "\u{2026}",
                more_above: "\u{f062}",
                scroll_thumb: "\u{2503}",
                scroll_track: "\u{2502}",
                check_on: "\u{f14a}",
                check_off: "\u{f096}",
                todo_pending: "\u{f10c}",
                todo_cancelled: "\u{f05e}",
                todo_blocked: "\u{f071}",
                progress_full: "\u{2501}",
                progress_empty: "\u{2500}",
                thinking: "\u{f0eb}",
                brand: "\u{25c6}",
                image: "\u{f03e}",
                file: "\u{f15b}",
                arrow: "\u{2192}",
                tokens_in: "\u{2191}",
                tokens_out: "\u{2193}",
                tokens_total: "\u{3a3}",
                tokens_cache: "\u{f0e7}",
                branch: "\u{2442} ",
            },
            Self::Ascii => Symbols {
                bullet: "*",
                tool_running: "~",
                tool_done: "+",
                tool_error: "x",
                prompt_marker: ">",
                value_marker: "-",
                more_below: "v",
                separator: "|",
                quote: "|",
                rule: "-",
                bar_full: "#",
                bar_empty: "-",
                spinner: &["-", "\\", "|", "/"],
                border: Border::ASCII,
                tool_preparing: ".",
                tool_waiting: "?",
                tool_denied: "!",
                tool_cancelled: "=",
                tool_ended: "_",
                warning: "!",
                info: "*",
                rail: "|",
                rail_thin: "|",
                tree_mid: "|-",
                tree_last: "`-",
                ellipsis: "...",
                more_above: "^",
                scroll_thumb: "#",
                scroll_track: "|",
                check_on: "[x]",
                check_off: "[ ]",
                todo_pending: "o",
                todo_cancelled: "-",
                todo_blocked: "!",
                progress_full: "#",
                progress_empty: "-",
                thinking: "~",
                brand: "*",
                image: "[img]",
                file: "[file]",
                arrow: "->",
                tokens_in: "in:",
                tokens_out: "out:",
                tokens_total: "total ",
                tokens_cache: "cache:",
                branch: "git:",
            },
        }
    }
}

/// The glyphs one preset draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Symbols {
    /// A transcript bullet for notices.
    pub bullet: &'static str,
    /// A tool call that is still running.
    pub tool_running: &'static str,
    /// A tool call that finished without an error.
    pub tool_done: &'static str,
    /// A tool call that failed.
    pub tool_error: &'static str,
    /// The mark before the input line.
    pub prompt_marker: &'static str,
    /// The mark on the chosen row of a list of values: a command's argument
    /// values over the draft, and the rows of a picker. It differs from the
    /// prompt's, so a list drawn near the input line never reads as a second
    /// prompt. One column wide, like the prompt's.
    pub value_marker: &'static str,
    /// The mark before the count of rows hidden below a held transcript view
    /// or below the slash popup's window.
    pub more_below: &'static str,
    /// Joins the parts of the status line.
    pub separator: &'static str,
    /// The bar before a block quote, repeated once per level of nesting.
    pub quote: &'static str,
    /// The mark a horizontal rule is drawn with, repeated across the pane.
    pub rule: &'static str,
    /// A filled cell of a proportional bar, as the `/context` report draws.
    pub bar_full: &'static str,
    /// An empty cell of a proportional bar.
    pub bar_empty: &'static str,
    /// The frames of the spinner beside a running turn, in the order they turn.
    ///
    /// The first frame is what a `reduced` preset freezes on, so it carries the
    /// same reading as the running glyph: something is still happening. The
    /// frames are their own rotation rather than `tool_running` repeated: a
    /// tool row waiting on a decision and a turn in flight are two different
    /// things, and the same mark would read as one.
    pub spinner: &'static [&'static str],
    /// The box a tool call's card is drawn in.
    pub border: Border,
    /// A tool call whose arguments are still arriving, before it runs.
    pub tool_preparing: &'static str,
    /// A tool call parked until someone answers its approval.
    pub tool_waiting: &'static str,
    /// A tool call the approval refused or left unanswered.
    pub tool_denied: &'static str,
    /// A tool call the reader stopped by interrupting the turn.
    pub tool_cancelled: &'static str,
    /// A tool call that ended with its turn for another reason.
    pub tool_ended: &'static str,
    /// A warning notice.
    pub warning: &'static str,
    /// An information notice.
    pub info: &'static str,
    /// The heavy left rail of a card: a user message, a tool call, a prompt.
    pub rail: &'static str,
    /// The thin left rail of quoted or secondary text: a quote, a thought, code.
    pub rail_thin: &'static str,
    /// A branch of a tree that has siblings below it.
    pub tree_mid: &'static str,
    /// The last branch of a tree.
    pub tree_last: &'static str,
    /// What stands for text cut off.
    pub ellipsis: &'static str,
    /// The mark before a count of rows hidden above.
    pub more_above: &'static str,
    /// The part of the scrollbar that shows the view.
    pub scroll_thumb: &'static str,
    /// The rest of the scrollbar.
    pub scroll_track: &'static str,
    /// A ticked box: a finished checklist item or an enabled option.
    pub check_on: &'static str,
    /// An empty box.
    pub check_off: &'static str,
    /// A to-do not started yet.
    pub todo_pending: &'static str,
    /// A to-do dropped.
    pub todo_cancelled: &'static str,
    /// A to-do that cannot go on.
    pub todo_blocked: &'static str,
    /// A filled cell of a thin progress bar.
    pub progress_full: &'static str,
    /// An empty cell of a thin progress bar.
    pub progress_empty: &'static str,
    /// The mark before the model's thinking.
    pub thinking: &'static str,
    /// The mark beside the product name on the start screen.
    pub brand: &'static str,
    /// The icon of an attached image.
    pub image: &'static str,
    /// The icon of an attached file.
    pub file: &'static str,
    /// An arrow from one value to another.
    pub arrow: &'static str,
    /// Before the tokens a request sent.
    pub tokens_in: &'static str,
    /// Before the tokens a request received.
    pub tokens_out: &'static str,
    /// Before a session's running token totals, to tell them from the last
    /// request's.
    pub tokens_total: &'static str,
    /// Before the tokens served from the provider's cache.
    pub tokens_cache: &'static str,
    /// Before the git branch of the workspace.
    pub branch: &'static str,
}

/// The pieces of a card's box, each one column wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Border {
    /// The corner that opens the title row.
    pub top_left: &'static str,
    /// The corner that closes the title row.
    pub top_right: &'static str,
    /// The corner that opens the closing row.
    pub bottom_left: &'static str,
    /// The corner that closes the closing row.
    pub bottom_right: &'static str,
    /// The line the top, the bottom and a divider are drawn with.
    pub horizontal: &'static str,
    /// The side of every row between the top and the bottom.
    pub vertical: &'static str,
    /// Where a divider meets the left side.
    pub tee_left: &'static str,
    /// Where a divider meets the right side.
    pub tee_right: &'static str,
}

impl Border {
    /// Box-drawing characters with rounded corners.
    pub const ROUNDED: Self = Self {
        top_left: "╭",
        top_right: "╮",
        bottom_left: "╰",
        bottom_right: "╯",
        horizontal: "─",
        vertical: "│",
        tee_left: "├",
        tee_right: "┤",
    };

    /// Plain ASCII, for terminals without box-drawing characters.
    pub const ASCII: Self = Self {
        top_left: "+",
        top_right: "+",
        bottom_left: "+",
        bottom_right: "+",
        horizontal: "-",
        vertical: "|",
        tee_left: "+",
        tee_right: "+",
    };
}

impl Default for Symbols {
    fn default() -> Self {
        SymbolPreset::Unicode.symbols()
    }
}

impl Symbols {
    /// Columns the prompt marker occupies before the input text.
    pub fn prompt_marker_width(self) -> u16 {
        u16::try_from(self.prompt_marker.chars().count()).unwrap_or(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    /// Every mark a preset draws, in one list.
    fn marks(symbols: &Symbols) -> Vec<&'static str> {
        let border = symbols.border;
        let mut marks = vec![
            symbols.bullet,
            symbols.tool_running,
            symbols.tool_done,
            symbols.tool_error,
            symbols.prompt_marker,
            symbols.value_marker,
            symbols.more_below,
            symbols.separator,
            symbols.quote,
            symbols.rule,
            symbols.bar_full,
            symbols.bar_empty,
            symbols.tool_preparing,
            symbols.tool_waiting,
            symbols.tool_denied,
            symbols.tool_cancelled,
            symbols.tool_ended,
            symbols.warning,
            symbols.info,
            symbols.rail,
            symbols.rail_thin,
            symbols.tree_mid,
            symbols.tree_last,
            symbols.ellipsis,
            symbols.more_above,
            symbols.scroll_thumb,
            symbols.scroll_track,
            symbols.check_on,
            symbols.check_off,
            symbols.todo_pending,
            symbols.todo_cancelled,
            symbols.todo_blocked,
            symbols.progress_full,
            symbols.progress_empty,
            symbols.thinking,
            symbols.brand,
            symbols.image,
            symbols.file,
            symbols.arrow,
            symbols.tokens_in,
            symbols.tokens_out,
            symbols.tokens_total,
            symbols.tokens_cache,
            symbols.branch,
            border.top_left,
            border.top_right,
            border.bottom_left,
            border.bottom_right,
            border.horizontal,
            border.vertical,
            border.tee_left,
            border.tee_right,
        ];
        marks.extend_from_slice(symbols.spinner);
        marks
    }

    #[test]
    fn the_ascii_preset_draws_only_ascii() {
        for mark in marks(&SymbolPreset::Ascii.symbols()) {
            assert!(mark.is_ascii(), "{mark:?} is not ASCII");
        }
    }

    #[test]
    fn the_unicode_rails_and_state_marks_take_one_column() {
        let symbols = SymbolPreset::Unicode.symbols();
        for mark in [
            symbols.rail,
            symbols.rail_thin,
            symbols.tool_preparing,
            symbols.tool_waiting,
            symbols.tool_denied,
            symbols.tool_cancelled,
            symbols.tool_ended,
            symbols.tool_done,
            symbols.tool_error,
            symbols.warning,
            symbols.todo_pending,
            symbols.check_on,
            symbols.check_off,
        ] {
            assert_eq!(mark.width(), 1, "{mark:?}");
        }
        assert!(symbols.spinner.iter().all(|frame| frame.width() == 1));
    }
}
