//! The skill addresses a draft holds: where each listed `/skill:<name>` sits,
//! whether the draft's addresses are blocks at all, and the send that moves
//! them to the start of the line, where the resolver reads a skill.

use std::ops::Range;

use super::Registry;

/// What every skill address starts with, as the draft's characters.
const SKILL_PREFIX: &[char] = &['/', 's', 'k', 'i', 'l', 'l', ':'];

impl Registry {
    /// The listed skill addresses in `chars`, as character ranges in order.
    ///
    /// An address is `/skill:` and a listed name, opened at a line start or
    /// after whitespace and closed by whitespace or the end, the rule
    /// [`Self::resolve`] reads an address by: the longest listed name wins, so
    /// `demo review` is one address and not `demo` with a word after it.
    /// `opens` says whether `chars[0]` starts a line, for a slice cut from a
    /// longer one. A draft only ever holds a few of these, so the scan looks
    /// for the `/` before it compares any name.
    pub(crate) fn skill_addresses(&self, chars: &[char], opens: bool) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        if self.skills.is_empty() {
            return found;
        }
        let mut index = 0;
        while index < chars.len() {
            let starts = chars[index] == '/'
                && if index == 0 {
                    opens
                } else {
                    chars[index - 1].is_whitespace()
                };
            match starts.then(|| self.address_end(chars, index)).flatten() {
                Some(end) => {
                    found.push(index..end);
                    index = end;
                }
                None => index += 1,
            }
        }
        found
    }

    /// Where the listed skill address starting at `chars[at]` ends, if one does.
    fn address_end(&self, chars: &[char], at: usize) -> Option<usize> {
        let after = at + SKILL_PREFIX.len();
        if chars.get(at..after)? != SKILL_PREFIX {
            return None;
        }
        self.skills
            .iter()
            .filter(|skill| !skill.name.is_empty())
            .filter_map(|skill| {
                let mut end = after;
                for character in skill.name.chars() {
                    if chars.get(end) != Some(&character) {
                        return None;
                    }
                    end += 1;
                }
                // An attachment chip right after the name ends it as a space does.
                chars
                    .get(end)
                    .is_none_or(|next| next.is_whitespace() || crate::anchor::decode(*next).is_some())
                    .then_some(end)
            })
            .max()
    }

    /// Whether skill addresses in a draft whose first characters are `head`
    /// are blocks: a draft that is another command (`/model ...`, `//text`,
    /// `!cmd`) is sent as typed, so an address inside it is only its words.
    ///
    /// `head` starts at the draft's first character that is not whitespace
    /// and holds at least [`Self::head_len`] characters when the draft does.
    pub(crate) fn skills_apply(&self, head: &[char]) -> bool {
        match head.first() {
            Some('!') => false,
            Some('/') => self.address_end(head, 0).is_some(),
            _ => true,
        }
    }

    /// How many characters [`Self::skills_apply`] reads.
    pub(crate) fn head_len(&self) -> usize {
        let longest = self
            .skills
            .iter()
            .map(|skill| skill.name.chars().count())
            .max()
            .unwrap_or(0);
        SKILL_PREFIX.len() + longest + 1
    }

    /// The listed skill addresses of a typed draft taken out of its text: the
    /// names in the order they were typed, each once, and the text without
    /// them. `None` when the draft holds none, or is another command.
    ///
    /// The harness reads a skill from the start of the line only, so the send
    /// writes every address there; an address leaves with one space beside
    /// it, and every other character of the draft, line breaks included,
    /// stays where it was.
    pub(crate) fn take_skills(&self, text: &str) -> Option<(Vec<String>, String)> {
        let chars: Vec<char> = text.chars().collect();
        let first = chars.iter().position(|character| !character.is_whitespace())?;
        if !self.skills_apply(&chars[first..]) {
            return None;
        }
        let addresses = self.skill_addresses(&chars, true);
        if addresses.is_empty() {
            return None;
        }
        let mut names: Vec<String> = Vec::with_capacity(addresses.len());
        let mut rest = String::with_capacity(text.len());
        let mut next = 0;
        for range in addresses {
            rest.extend(&chars[next..range.start]);
            let name: String = chars[range.start + SKILL_PREFIX.len()..range.end].iter().collect();
            if !names.contains(&name) {
                names.push(name);
            }
            next = range.end;
            if chars.get(next) == Some(&' ') {
                next += 1;
            } else if rest.ends_with(' ') {
                rest.pop();
            }
        }
        rest.extend(&chars[next..]);
        Some((names, rest))
    }
}
