//! Reasoning that a server leaves in the answer as `<think>…</think>`.
//!
//! A server without a reasoning parser for its model, as a local one often is,
//! streams the reasoning as the start of the answer. It is told apart only
//! there: the tag anywhere else is text the model wrote about.

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

#[derive(Debug, Default, PartialEq, Eq)]
enum Place {
    /// Nothing but blanks, or the start of the opening tag, arrived so far.
    #[default]
    Start,
    Inside,
    /// Behind the closing tag, where the blank lines before the answer go.
    Behind,
    Answer,
}

/// A piece of the content stream.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Piece {
    Reasoning(String),
    Text(String),
}

#[derive(Debug, Default)]
pub(super) struct ThinkTags {
    place: Place,
    /// Text that may be a part of a tag still arriving.
    held: String,
}

impl ThinkTags {
    /// The reasoning came in a field of its own, so the content is the answer.
    pub(super) fn separate(&mut self) {
        if self.held.is_empty() {
            self.place = Place::Answer;
        }
    }

    pub(super) fn feed(&mut self, text: String) -> Vec<Piece> {
        if self.place == Place::Answer {
            return vec![Piece::Text(text)];
        }
        self.held.push_str(&text);
        let mut pieces = Vec::new();
        if self.place == Place::Start {
            let start = self.held.trim_start();
            if let Some(inside) = start.strip_prefix(OPEN) {
                self.held = inside.to_string();
                self.place = Place::Inside;
            } else if OPEN.starts_with(start) {
                return pieces;
            } else {
                self.place = Place::Answer;
            }
        }
        if self.place == Place::Inside {
            if let Some((reasoning, behind)) = self.held.split_once(CLOSE) {
                pieces.push(Piece::Reasoning(reasoning.to_string()));
                self.held = behind.to_string();
                self.place = Place::Behind;
            } else {
                let partial = (1..CLOSE.len())
                    .rev()
                    .find(|length| self.held.ends_with(&CLOSE[..*length]))
                    .unwrap_or(0);
                let kept = self.held.split_off(self.held.len() - partial);
                pieces.push(Piece::Reasoning(std::mem::replace(&mut self.held, kept)));
            }
        }
        if self.place == Place::Behind {
            self.held = self.held.trim_start().to_string();
            if !self.held.is_empty() {
                self.place = Place::Answer;
            }
        }
        if self.place == Place::Answer {
            pieces.push(Piece::Text(std::mem::take(&mut self.held)));
        }
        pieces.retain(|piece| !matches!(piece, Piece::Reasoning(text) | Piece::Text(text) if text.is_empty()));
        pieces
    }

    /// What was held back when the content ended.
    pub(super) fn finish(&mut self) -> Option<Piece> {
        let held = std::mem::take(&mut self.held);
        let inside = self.place == Place::Inside;
        self.place = Place::Answer;
        match held {
            held if held.is_empty() => None,
            held if inside => Some(Piece::Reasoning(held)),
            held => Some(Piece::Text(held)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Piece, ThinkTags};

    /// The reasoning and the answer of `content`, cut into chunks of `size` characters.
    fn read(content: &str, size: usize) -> (String, String) {
        let mut tags = ThinkTags::default();
        let chars: Vec<char> = content.chars().collect();
        let mut pieces: Vec<Piece> = chars
            .chunks(size)
            .flat_map(|chunk| tags.feed(chunk.iter().collect()))
            .collect();
        pieces.extend(tags.finish());
        pieces
            .into_iter()
            .fold(Default::default(), |(mut reasoning, mut text), piece| {
                match piece {
                    Piece::Reasoning(piece) => reasoning.push_str(&piece),
                    Piece::Text(piece) => text.push_str(&piece),
                }
                (reasoning, text)
            })
    }

    #[test]
    fn only_a_think_block_at_the_start_is_reasoning_however_it_is_cut() {
        for (content, reasoning, text) in [
            (
                "<think>\n생각 a < b </th\n</think>\n\n답 <think>x</think>",
                "\n생각 a < b </th\n",
                "답 <think>x</think>",
            ),
            ("\n<think></think>Hi", "", "Hi"),
            ("<think>never closed </thi", "never closed </thi", ""),
            ("Use <think> tags", "", "Use <think> tags"),
            ("<thin", "", "<thin"),
            ("  indented", "", "  indented"),
        ] {
            for size in 1..=content.chars().count() {
                assert_eq!(
                    read(content, size),
                    (reasoning.to_string(), text.to_string()),
                    "{content:?} by {size}"
                );
            }
        }
    }
}
