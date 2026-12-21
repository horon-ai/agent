//! Lexical colour for code shown in the transcript.
//!
//! A code block in an answer and a line in a diff preview are short excerpts,
//! often cut mid-construct, so a parser would be both too heavy and too strict.
//! This is a lexer: it recognises comments, strings, numbers, keywords, function
//! calls and type names one line at a time, carrying only whether a block
//! comment is still open into the next line. Whatever it does not recognise is
//! drawn in the block's own colour, so a language it has no table for still
//! reads as code, just with fewer colours.
//!
//! Work per line is bounded: past [`MAX_HIGHLIGHT`] characters the rest of the
//! line keeps the base style, so a minified file pasted as one line costs no
//! more than a page of ordinary code.

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::theme::Theme;

/// Characters of one line that get colour; the rest keep the base style.
const MAX_HIGHLIGHT: usize = 2_000;

/// The language a fence names, as far as the lexer cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    Rust,
    Script,
    Python,
    Go,
    Shell,
    Json,
    Toml,
    Yaml,
    CLike,
    Other,
}

impl Lang {
    /// The language a fence's info string names: its first word, any case.
    pub(crate) fn from_info(info: &str) -> Self {
        let word = info
            .split(|character: char| character.is_whitespace() || character == ',' || character == '{')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match word.as_str() {
            "rust" | "rs" => Self::Rust,
            "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" | "mjs" | "cjs" => Self::Script,
            "py" | "python" | "python3" => Self::Python,
            "go" | "golang" => Self::Go,
            "sh" | "bash" | "zsh" | "shell" | "console" | "fish" => Self::Shell,
            "json" | "jsonc" | "json5" => Self::Json,
            "toml" => Self::Toml,
            "yaml" | "yml" => Self::Yaml,
            "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "java" | "kotlin" | "kt" | "swift" | "cs" | "csharp"
            | "dart" | "scala" => Self::CLike,
            _ => Self::Other,
        }
    }

    /// The language a file path's extension names.
    pub(crate) fn from_path(path: &str) -> Self {
        let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
        Self::from_info(extension)
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &[
                "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
                "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
                "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
                "where", "while",
            ],
            Self::Script => &[
                "async",
                "await",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "continue",
                "default",
                "delete",
                "do",
                "else",
                "export",
                "extends",
                "false",
                "finally",
                "for",
                "from",
                "function",
                "if",
                "import",
                "in",
                "instanceof",
                "interface",
                "let",
                "new",
                "null",
                "of",
                "return",
                "static",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "type",
                "typeof",
                "undefined",
                "var",
                "void",
                "while",
                "yield",
            ],
            Self::Python => &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else",
                "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None",
                "not", "or", "pass", "raise", "return", "self", "True", "try", "while", "with", "yield",
            ],
            Self::Go => &[
                "break",
                "case",
                "chan",
                "const",
                "continue",
                "default",
                "defer",
                "else",
                "false",
                "for",
                "func",
                "go",
                "if",
                "import",
                "interface",
                "map",
                "nil",
                "package",
                "range",
                "return",
                "select",
                "struct",
                "switch",
                "true",
                "type",
                "var",
            ],
            Self::Shell => &[
                "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in", "local",
                "return", "then", "until", "while",
            ],
            Self::Json | Self::Toml | Self::Yaml => &["false", "null", "true"],
            Self::CLike => &[
                "auto",
                "bool",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "continue",
                "default",
                "delete",
                "do",
                "else",
                "enum",
                "extern",
                "false",
                "final",
                "for",
                "fun",
                "func",
                "if",
                "import",
                "include",
                "interface",
                "let",
                "namespace",
                "new",
                "null",
                "nullptr",
                "override",
                "package",
                "private",
                "protected",
                "public",
                "return",
                "static",
                "struct",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "typedef",
                "using",
                "val",
                "var",
                "virtual",
                "void",
                "while",
            ],
            Self::Other => &[],
        }
    }

    /// The marker that starts a comment running to the end of the line.
    fn line_comment(self) -> Option<&'static str> {
        match self {
            Self::Rust | Self::Script | Self::Go | Self::CLike | Self::Json => Some("//"),
            Self::Python | Self::Shell | Self::Toml | Self::Yaml => Some("#"),
            Self::Other => None,
        }
    }

    /// Whether `/* … */` comments exist in the language.
    fn block_comments(self) -> bool {
        matches!(self, Self::Rust | Self::Script | Self::Go | Self::CLike | Self::Json)
    }
}

/// The lexer's memory between lines.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Highlighter {
    lang: Lang,
    in_block_comment: bool,
}

/// The kind of one run of characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    Comment,
    Str,
    Number,
    Keyword,
    Function,
    Type,
}

impl Highlighter {
    pub(crate) fn new(lang: Lang) -> Self {
        Self {
            lang,
            in_block_comment: false,
        }
    }

    /// The spans of one line, `base` where no token applies.
    pub(crate) fn line(&mut self, text: &str, theme: &Theme, base: Style) -> Vec<Span<'static>> {
        let style = |kind: Kind| match kind {
            Kind::Plain => base,
            Kind::Comment => base.fg(theme.surface.syntax_comment).add_modifier(Modifier::ITALIC),
            Kind::Str => base.fg(theme.surface.syntax_string),
            Kind::Number => base.fg(theme.surface.syntax_number),
            Kind::Keyword => base.fg(theme.surface.syntax_keyword),
            Kind::Function => base.fg(theme.surface.syntax_function),
            Kind::Type => base.fg(theme.surface.syntax_type),
        };
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut push = |kind: Kind, run: &str| {
            if run.is_empty() {
                return;
            }
            let style = style(kind);
            if let Some(last) = spans.last_mut()
                && last.style == style
            {
                last.content.to_mut().push_str(run);
                return;
            }
            spans.push(Span::styled(run.to_string(), style));
        };
        if self.lang == Lang::Other {
            push(Kind::Plain, text);
            return spans;
        }
        let (head, tail) = split_at_chars(text, MAX_HIGHLIGHT);
        let bytes = head.as_bytes();
        let keywords = self.lang.keywords();
        let line_comment = self.lang.line_comment();
        let mut index = 0;
        while index < bytes.len() {
            let rest = &head[index..];
            if self.in_block_comment {
                match rest.find("*/") {
                    Some(end) => {
                        push(Kind::Comment, &rest[..end + 2]);
                        index += end + 2;
                        self.in_block_comment = false;
                    }
                    None => {
                        push(Kind::Comment, rest);
                        index = bytes.len();
                    }
                }
                continue;
            }
            if self.lang.block_comments() && rest.starts_with("/*") {
                self.in_block_comment = true;
                push(Kind::Comment, "/*");
                index += 2;
                continue;
            }
            if let Some(marker) = line_comment
                && rest.starts_with(marker)
                && (marker != "#" || index == 0 || bytes[index - 1].is_ascii_whitespace())
            {
                push(Kind::Comment, rest);
                break;
            }
            let character = rest.chars().next().unwrap_or(' ');
            if character == '"' || character == '`' || (character == '\'' && self.quotes_strings(rest)) {
                let end = string_end(rest, character);
                push(Kind::Str, &rest[..end]);
                index += end;
                continue;
            }
            if character.is_ascii_digit() && (index == 0 || !is_word_byte(bytes[index - 1])) {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                    .unwrap_or(rest.len());
                push(Kind::Number, &rest[..end]);
                index += end;
                continue;
            }
            if character.is_alphabetic() || character == '_' {
                let end = rest
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                let word = &rest[..end];
                let after = rest[end..].trim_start();
                let kind = if keywords.contains(&word) {
                    Kind::Keyword
                } else if matches!(self.lang, Lang::Json | Lang::Toml | Lang::Yaml) {
                    if after.starts_with(':') || after.starts_with('=') {
                        Kind::Function
                    } else {
                        Kind::Plain
                    }
                } else if after.starts_with('(') || (self.lang == Lang::Rust && after.starts_with('!')) {
                    Kind::Function
                } else if self.lang != Lang::Shell && word.chars().next().is_some_and(char::is_uppercase) {
                    Kind::Type
                } else {
                    Kind::Plain
                };
                push(kind, word);
                index += end;
                continue;
            }
            let end = character.len_utf8();
            push(Kind::Plain, &rest[..end]);
            index += end;
        }
        push(Kind::Plain, tail);
        spans
    }

    /// Whether a `'` opens a string here. In Rust it is a lifetime (`'a`)
    /// unless it encloses one character (`'x'`, `'\n'`).
    fn quotes_strings(self, rest: &str) -> bool {
        if self.lang != Lang::Rust {
            return true;
        }
        let mut chars = rest.chars().skip(1);
        match chars.next() {
            Some('\\') => true,
            Some(_) => chars.next() == Some('\''),
            None => false,
        }
    }
}

/// Bytes of `rest` up to and including the quote that closes the string it
/// opens, or the whole line when it does not close.
fn string_end(rest: &str, quote: char) -> usize {
    let mut escaped = false;
    for (offset, character) in rest.char_indices().skip(1) {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if character == quote {
            return offset + character.len_utf8();
        }
    }
    rest.len()
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `text` split after `limit` characters.
fn split_at_chars(text: &str, limit: usize) -> (&str, &str) {
    match text.char_indices().nth(limit) {
        Some((offset, _)) => text.split_at(offset),
        None => (text, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn kinds(lang: Lang, lines: &[&str]) -> Vec<Vec<(String, Style)>> {
        let theme = Theme::default();
        let mut highlighter = Highlighter::new(lang);
        lines
            .iter()
            .map(|line| {
                highlighter
                    .line(line, &theme, Style::default())
                    .into_iter()
                    .map(|span| (span.content.into_owned(), span.style))
                    .collect()
            })
            .collect()
    }

    fn style_of(spans: &[(String, Style)], text: &str) -> Style {
        spans
            .iter()
            .find(|(content, _)| content.contains(text))
            .map(|(_, style)| *style)
            .unwrap_or_else(|| panic!("no span holds {text:?}: {spans:?}"))
    }

    #[test]
    fn rust_keywords_strings_and_comments_get_their_own_colours() {
        let theme = Theme::default();
        let lines = kinds(Lang::Rust, &["let x = \"a\"; // c"]);
        let spans = &lines[0];
        assert_eq!(style_of(spans, "let").fg, Some(theme.surface.syntax_keyword));
        assert_eq!(style_of(spans, "\"a\"").fg, Some(theme.surface.syntax_string));
        assert_eq!(style_of(spans, "// c").fg, Some(theme.surface.syntax_comment));
        let joined: String = spans.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(joined, "let x = \"a\"; // c");
    }

    #[test]
    fn a_block_comment_carries_into_the_next_line() {
        let theme = Theme::default();
        let lines = kinds(Lang::CLike, &["int a; /* open", "still comment */ return a;"]);
        assert_eq!(
            style_of(&lines[1], "still comment").fg,
            Some(theme.surface.syntax_comment)
        );
        assert_eq!(style_of(&lines[1], "return").fg, Some(theme.surface.syntax_keyword));
    }

    #[test]
    fn a_rust_lifetime_is_not_a_string() {
        let theme = Theme::default();
        let lines = kinds(Lang::Rust, &["fn f<'a>(x: &'a str) -> char { 'x' }"]);
        assert_eq!(style_of(&lines[0], "'x'").fg, Some(theme.surface.syntax_string));
        assert_ne!(style_of(&lines[0], "str").fg, Some(theme.surface.syntax_string));
    }

    #[test]
    fn an_unknown_language_keeps_the_text_whole_in_one_style() {
        let lines = kinds(Lang::from_info("brainfuck"), &["+[--->++<]>+."]);
        assert_eq!(lines[0].len(), 1);
        assert_eq!(Lang::from_info("TypeScript"), Lang::Script);
        assert_eq!(Lang::from_path("src/main.rs"), Lang::Rust);
    }
}
