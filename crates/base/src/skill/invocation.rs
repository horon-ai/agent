use super::SkillRegistry;

/// A slash-command skill invocation with an optional trailing prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillInvocation<'a> {
    pub name: &'a str,
    pub prompt: Option<&'a str>,
}

/// Whether a name can be addressed as `/name`.
///
/// A registered name may contain any character a skill name can carry: spaces,
/// a `/` between namespace and name, and non-ASCII letters. The one thing it
/// must not look like is a filesystem path, because a terminal file drop such as
/// `/tmp/screenshot.png` is ordinary user input: a segment with a dot or a
/// backslash reads as a path, and such a name stays unaddressable even when a
/// skill happens to be registered under it.
fn is_addressable(name: &str) -> bool {
    !name.contains('\\')
        && name
            .split('/')
            .all(|segment| !segment.is_empty() && !segment.contains('.'))
}

/// The identifier shape [`SkillRegistry::parse_invocation`] accepts on its own.
fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

impl SkillRegistry {
    /// Parse `/skill-name` and `/skill-name prompt...` invocations.
    ///
    /// The trailing prompt is kept verbatim apart from surrounding whitespace.
    /// Quotes are intentionally not interpreted as shell syntax, so incomplete
    /// or literal quotes can never put the input path into a continuation state.
    /// Skill command tokens are limited to identifier-like names. In particular,
    /// path separators and filename punctuation are rejected so a terminal file
    /// drop such as `/tmp/screenshot.png` remains ordinary user input.
    pub fn parse_invocation(input: &str) -> Option<SkillInvocation<'_>> {
        let trimmed = input.trim();
        let invocation = trimmed.strip_prefix('/')?;
        let name_end = invocation.find(char::is_whitespace).unwrap_or(invocation.len());
        let name = &invocation[..name_end];
        if !is_identifier(name) {
            return None;
        }

        let prompt = invocation[name_end..].trim();
        let prompt = match prompt.as_bytes() {
            [b'"', .., b'"'] | [b'\'', .., b'\''] if prompt.len() >= 2 => &prompt[1..prompt.len() - 1],
            _ => prompt,
        };
        Some(SkillInvocation {
            name,
            prompt: (!prompt.is_empty()).then_some(prompt),
        })
    }

    /// Resolve a slash invocation against registered names.
    ///
    /// Registered names may contain spaces and a namespace separator, so every
    /// whitespace boundary is tried longest first and the first registered,
    /// addressable name wins. Unknown names fall back to the identifier-shaped
    /// result from [`Self::parse_invocation`], which keeps a terminal file drop
    /// as ordinary input.
    ///
    /// `/skill:<name> prompt` names the same skill explicitly. It must resolve
    /// to a registered name: there is no identifier fallback behind the prefix,
    /// and a first token shaped like a file path is refused before any name is
    /// matched, whatever happens to be registered.
    pub fn resolve_invocation<'a>(&self, input: &'a str) -> Option<SkillInvocation<'a>> {
        let invocation = input.trim().strip_prefix('/')?;
        if let Some(named) = invocation.strip_prefix("skill:") {
            let first = named.split(char::is_whitespace).next().unwrap_or(named);
            if !is_addressable(first) {
                return None;
            }
            return self.resolve_registered(named);
        }
        self.resolve_registered(invocation)
            .or_else(|| Self::parse_invocation(input))
    }

    /// The longest registered, addressable name at the start of `invocation`.
    fn resolve_registered<'a>(&self, invocation: &'a str) -> Option<SkillInvocation<'a>> {
        let filter = super::filter::SkillFilter::from_env();
        if filter.is_disabled() {
            return None;
        }
        let boundaries = std::iter::once(invocation.len()).chain(
            invocation
                .char_indices()
                .rev()
                .filter_map(|(index, ch)| ch.is_whitespace().then_some(index)),
        );

        for end in boundaries {
            let name = &invocation[..end];
            if name.is_empty()
                || !is_addressable(name)
                || !self
                    .skills
                    .get(name)
                    .is_some_and(|skill| filter.allows(name, &skill.name))
            {
                continue;
            }
            return Some(SkillInvocation {
                name,
                prompt: split_prompt(&invocation[end..]),
            });
        }
        None
    }
}

/// The trailing prompt of one invocation, without its surrounding quotes.
fn split_prompt(rest: &str) -> Option<&str> {
    let prompt = rest.trim();
    let prompt = match prompt.as_bytes() {
        [b'"', .., b'"'] | [b'\'', .., b'\''] if prompt.len() >= 2 => &prompt[1..prompt.len() - 1],
        _ => prompt,
    };
    (!prompt.is_empty()).then_some(prompt)
}
