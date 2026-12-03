//! Reasoning-line markdown formatting.
//!
//! Persisted reasoning traces are re-rendered as the same dim+italic markdown the
//! live streaming path emitted, so a reloaded, resumed, or remotely synced
//! session reads exactly like the stream it replaced. These pure string helpers
//! live with the session renderer that consumes them.

/// Invisible separator placed just inside both ends of an emphasis run so the
/// flanking `*` are always adjacent to non-whitespace (see
/// [`reasoning_line_markup`]).
pub(crate) const REASONING_SENTINEL: &str = "\u{2063}";

#[inline]
fn is_reasoning_escape(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '&' | '~' | '|' | '$'
    )
}

/// Recover the original Markdown from a line produced by
/// [`reasoning_line_markup`]. Native frontends can style reasoning themselves
/// instead of interpreting the terminal's escaped emphasis wrapper. Ordinary
/// Markdown is never unescaped here.
pub fn reasoning_line_content(line: &str) -> Option<String> {
    let body = reasoning_line_body(line)?;
    let mut content = String::with_capacity(body.len());
    unescape_reasoning_body(body, &mut content);
    Some(content)
}

fn reasoning_line_body(line: &str) -> Option<&str> {
    line.trim_end_matches([' ', '\r', '\n'])
        .strip_prefix("*\u{2063}")?
        .strip_suffix("\u{2063}*")
}

fn unescape_reasoning_body(body: &str, out: &mut String) {
    if !body.as_bytes().contains(&b'\\') {
        out.push_str(body);
        return;
    }
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        let escaped = (ch == '\\')
            .then(|| chars.next_if(|&next| is_reasoning_escape(next)))
            .flatten();
        out.push(escaped.unwrap_or(ch));
    }
}

/// Split a rendered history body into the reasoning it starts with and the
/// answer that follows.
///
/// The daemon writes a stored assistant row as the reasoning markup, the block
/// terminator, then the answer. Blank lines inside the reasoning are paragraph
/// breaks and belong to it; the blank line that ends the block is dropped.
/// Answers `None` when the body carries no reasoning markup, so a caller can
/// keep the body as it is for every other row.
pub fn split_rendered_reasoning(content: &str) -> Option<(String, String)> {
    // Every reasoning line is wrapped in the sentinel, so a body without one
    // carries no reasoning: answer before walking lines or filling buffers.
    if !content.contains(REASONING_SENTINEL) {
        return None;
    }
    let mut reasoning = String::new();
    let mut has_reasoning = false;
    let mut blanks = 0usize;
    let mut answer_start = None;
    let mut offset = 0usize;
    for line in content.split('\n') {
        let line_start = offset;
        offset += line.len() + 1;
        if line.trim().is_empty() {
            blanks += 1;
            continue;
        }
        if let Some(body) = reasoning_line_body(line) {
            if !has_reasoning {
                reasoning.reserve(body.len() + blanks);
            }
            for _ in 0..blanks {
                if has_reasoning {
                    reasoning.push('\n');
                }
                has_reasoning = true;
            }
            blanks = 0;
            if has_reasoning {
                reasoning.push('\n');
            }
            has_reasoning = true;
            unescape_reasoning_body(body, &mut reasoning);
        } else {
            answer_start = Some(line_start);
            break;
        }
    }
    if !has_reasoning {
        return None;
    }
    let answer = match answer_start {
        Some(start) => content[start..].to_string(),
        None => String::new(),
    };
    Some((reasoning, answer))
}

/// Wrap a completed reasoning line as dim+italic markdown.
///
/// Empty lines become a bare newline (no empty emphasis run). The result always
/// ends in a CommonMark hard break (`"  \n"`).
///
/// The trailing two spaces are a CommonMark *hard break*: without them,
/// consecutive reasoning lines (each terminated by a single `\n`) collapse into
/// one paragraph where the line breaks render as spaces, so multi-line thinking
/// shows up as a single run-on line. The hard break keeps each reasoning line on
/// its own visual row, matching the model's line structure.
///
/// The sentinel must wrap both ends because CommonMark's emphasis flanking rules
/// require the opening `*` to not be followed by whitespace and the closing `*`
/// to not be preceded by whitespace. A reasoning line that starts or ends with
/// whitespace (or is whitespace-only) would otherwise leave the asterisks as
/// literal text and break the dim/italic styling. The zero-width sentinels
/// guarantee both asterisks are flanked by non-whitespace regardless of the body.
pub fn reasoning_line_markup(line: &str) -> String {
    if line.is_empty() {
        return "\n".to_string();
    }
    let mut out = String::with_capacity(line.len() + 14);
    out.push('*');
    out.push_str(REASONING_SENTINEL);
    if line.chars().any(is_reasoning_escape) {
        for ch in line.chars() {
            if is_reasoning_escape(ch) {
                out.push('\\');
            }
            out.push(ch);
        }
    } else {
        out.push_str(line);
    }
    out.push_str(REASONING_SENTINEL);
    out.push_str("*  \n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_line_markup_matches_streamed_markup() {
        assert_eq!(
            reasoning_line_markup("step one"),
            format!("*{REASONING_SENTINEL}step one{REASONING_SENTINEL}*  \n")
        );
    }

    #[test]
    fn reasoning_line_markup_escapes_inline_markdown() {
        assert_eq!(
            reasoning_line_markup("a*b_c"),
            format!("*{REASONING_SENTINEL}a\\*b\\_c{REASONING_SENTINEL}*  \n")
        );
    }

    #[test]
    fn reasoning_line_markup_blank_line_is_bare_newline() {
        assert_eq!(reasoning_line_markup(""), "\n");
    }

    #[test]
    fn reasoning_markup_round_trips_original_markdown() {
        for text in [
            "**Checking top live tabs**",
            "  **é文字** and `code`  ",
            r"literal \*star\*, C:\work, [docs](https://example.com), $x_1$",
            "\\*_`[]<>&~|$",
            " ",
        ] {
            let markup = reasoning_line_markup(text);
            assert_eq!(reasoning_line_content(&markup).as_deref(), Some(text));
        }
    }

    #[test]
    fn reasoning_decoder_requires_both_sentinels_and_wrapper() {
        for text in ["**heading**", r"\*literal\*", "*\u{2063}unfinished", "*ordinary*", ""] {
            assert_eq!(reasoning_line_content(text), None);
        }
    }

    /// A body without reasoning markup is answered `None`, and one carrying
    /// the markup the renderer writes splits into its lines and the answer.
    #[test]
    fn split_rendered_reasoning_names_the_answer_only_when_reasoning_precedes_it() {
        assert_eq!(split_rendered_reasoning("the answer\nsecond line"), None);
        assert_eq!(split_rendered_reasoning("plain text with \u{2063} sentinel"), None);
        let body = format!(
            "\n{}\n{}\nthe answer\nsecond line",
            reasoning_line_markup("step *one*"),
            reasoning_line_markup("step two"),
        );
        assert_eq!(
            split_rendered_reasoning(&body),
            Some((
                "\nstep *one*\n\nstep two".to_string(),
                "the answer\nsecond line".to_string()
            ))
        );
        let only_reasoning = reasoning_line_markup("solo thought");
        assert_eq!(
            split_rendered_reasoning(&only_reasoning),
            Some(("solo thought".to_string(), String::new()))
        );
    }
}
