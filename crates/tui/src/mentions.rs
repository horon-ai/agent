//! The token under the caret that opens an inline list.
//!
//! Two kinds of token open the popup anywhere in the draft, not only at its
//! start: a `/skill:` address, whose chosen row becomes one more skill block,
//! and a path mention, whose chosen row replaces the token with the path.
//!
//! A path mention starts with `@` (a path inside the session's workspace) or
//! `~/` (a path under the home directory), after the start of a line or a
//! space. `@` with a bare word searches every file and folder of the workspace
//! by fuzzy match; a token with a `/` in it lists that folder instead. A name
//! with a space in it is written quoted, as `@"dir name/file"` or `"~/dir
//! name/"`, and an open quote before the caret keeps the token going across
//! the space.
//!
//! The work is bounded at every edge: the token is read from at most
//! [`TOKEN_WINDOW`] characters before the caret, one folder listing reads at
//! most [`MAX_LISTING`] entries, the workspace walk keeps at most
//! [`MAX_WALK`] paths and honours `.gitignore`, and the popup offers at most
//! [`MAX_ROWS`] rows. A listing never leaves its root: `..`, an absolute path
//! and a symlink out of the root are refused.

use std::path::{Component, Path, PathBuf};

use crate::commands::{Entry, Group};

/// Characters before the caret a token is looked for in.
pub(crate) const TOKEN_WINDOW: usize = 256;
/// Entries one folder listing reads before it stops.
const MAX_LISTING: usize = 4096;
/// Paths the workspace walk keeps.
const MAX_WALK: usize = 20_000;
/// Folders the workspace walk descends below the root.
const MAX_DEPTH: usize = 16;
/// Rows a path list offers.
const MAX_ROWS: usize = 50;
/// The bonus a hit in the file name carries over a hit spread along the path.
const NAME_BONUS: i32 = 50_000;

/// What a token opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A `/skill:` address; the row becomes a skill block.
    Skill,
    /// A path mention; the row replaces the token.
    Path,
}

/// Where a path mention is rooted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Root {
    /// `@`: the session's workspace.
    Workspace,
    /// `~/`: the home directory.
    Home,
}

/// One token before the caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: Kind,
    /// Where a path mention is rooted; [`Root::Workspace`] for a skill.
    pub root: Root,
    /// Whether the token opened a quote.
    pub quoted: bool,
    /// The character index the token starts at, its marker included.
    pub start: usize,
    /// The character index of the caret, where the token ends.
    pub end: usize,
    /// What the list is ranked for: the path after the marker, or the skill
    /// address without its slash (`skill:name`).
    pub query: String,
}

/// The token that ends at the caret, if one opens a list.
///
/// `before` is the text of the caret's line up to the caret, and `offset` the
/// character index in the draft `before` starts at. `before` may be cut from a
/// longer line, so its first character only counts as a line start when
/// `line_start` says so.
pub(crate) fn token_at(before: &str, offset: usize, line_start: bool) -> Option<Token> {
    let chars: Vec<char> = before.chars().collect();
    let end = offset + chars.len();
    let opens_at = |index: usize| -> bool {
        if index == 0 {
            line_start
        } else {
            chars[index - 1].is_whitespace()
        }
    };
    // An open quote keeps a path going across a space.
    if let Some(quote) = chars.iter().rposition(|character| *character == '"') {
        let inside: String = chars[quote + 1..].iter().collect();
        if quote >= 1 && chars[quote - 1] == '@' && opens_at(quote - 1) {
            return Some(Token {
                kind: Kind::Path,
                root: Root::Workspace,
                quoted: true,
                start: offset + quote - 1,
                end,
                query: inside,
            });
        }
        if opens_at(quote)
            && let Some(rest) = inside.strip_prefix("~/")
        {
            return Some(Token {
                kind: Kind::Path,
                root: Root::Home,
                quoted: true,
                start: offset + quote,
                end,
                query: rest.to_string(),
            });
        }
    }
    let word_start = chars
        .iter()
        .rposition(|character| character.is_whitespace())
        .map_or(0, |space| space + 1);
    if !opens_at(word_start) {
        return None;
    }
    let word: String = chars[word_start..].iter().collect();
    let start = offset + word_start;
    if word.contains('"') {
        return None;
    }
    if let Some(rest) = word.strip_prefix('@') {
        return Some(Token {
            kind: Kind::Path,
            root: Root::Workspace,
            quoted: false,
            start,
            end,
            query: rest.to_string(),
        });
    }
    if let Some(rest) = word.strip_prefix("~/") {
        return Some(Token {
            kind: Kind::Path,
            root: Root::Home,
            quoted: false,
            start,
            end,
            query: rest.to_string(),
        });
    }
    if let Some(rest) = word.strip_prefix('/')
        && rest.starts_with("skill:")
    {
        return Some(Token {
            kind: Kind::Skill,
            root: Root::Workspace,
            quoted: false,
            start,
            end,
            query: rest.to_string(),
        });
    }
    None
}

/// The text a chosen path puts in place of the token, and how many characters
/// before its end the caret goes.
///
/// A name with a space is quoted. A folder keeps the caret inside the quote so
/// the next keys list the folder; a file closes the token with a space.
pub(crate) fn render(token: &Token, path: &str) -> (String, usize) {
    let marker = match token.root {
        Root::Workspace => "@",
        Root::Home => "~/",
    };
    let folder = path.ends_with('/');
    let quoted = token.quoted || path.chars().any(char::is_whitespace);
    let text = match (quoted, token.root) {
        (false, _) => format!("{marker}{path}"),
        (true, Root::Workspace) => format!("@\"{path}\""),
        (true, Root::Home) => format!("\"~/{path}\""),
    };
    match (folder, quoted) {
        (true, true) => (text, 1),
        (true, false) => (text, 0),
        (false, _) => (format!("{text} "), 0),
    }
}

/// The skill rows a `/skill:` token offers, best match first.
pub(crate) fn skill_matches(entries: &[Entry], token: &Token) -> Vec<Entry> {
    let skills: Vec<Entry> = entries
        .iter()
        .filter(|entry| entry.group == Group::Skill)
        .cloned()
        .collect();
    crate::help::popup_matches(&skills, &token.query)
}

/// The workspace's files and folders, read once while a mention is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Index {
    /// The workspace the paths are relative to.
    root: PathBuf,
    /// Relative paths with `/` separators; a folder ends with `/`.
    paths: Vec<String>,
}

impl Index {
    /// Walk `root`, skipping what `.gitignore` and hidden names leave out.
    pub(crate) fn build(root: &Path) -> Self {
        let mut paths = Vec::new();
        let walk = ignore::WalkBuilder::new(root)
            .hidden(true)
            .git_ignore(true)
            .git_exclude(true)
            .git_global(true)
            .require_git(false)
            .follow_links(false)
            .max_depth(Some(MAX_DEPTH))
            .build();
        for entry in walk.flatten() {
            if entry.depth() == 0 {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(root) else {
                continue;
            };
            let Some(mut path) = slash_path(relative) else {
                continue;
            };
            if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                path.push('/');
            }
            paths.push(path);
            if paths.len() >= MAX_WALK {
                break;
            }
        }
        Self {
            root: root.to_path_buf(),
            paths,
        }
    }

    /// The workspace this index was read from.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The paths matching `query`, best first: a hit in the file name before
    /// one spread along the path, then the shorter path.
    fn matches(&self, query: &str) -> Vec<String> {
        let mut scored: Vec<(i32, &str)> = self
            .paths
            .iter()
            .filter_map(|path| {
                let name = file_name(path);
                match crate::fuzzy::find(query, name) {
                    Some(hit) => Some((hit.score.saturating_add(NAME_BONUS), path.as_str())),
                    None => crate::fuzzy::find(query, path).map(|hit| (hit.score, path.as_str())),
                }
            })
            .collect();
        scored.sort_by(|(left_score, left), (right_score, right)| {
            right_score
                .cmp(left_score)
                .then_with(|| left.len().cmp(&right.len()))
                .then_with(|| left.cmp(right))
        });
        scored
            .into_iter()
            .take(MAX_ROWS)
            .map(|(_, path)| path.to_string())
            .collect()
    }
}

/// Whether a path token searches the workspace walk rather than listing one
/// folder: a bare word after `@`. A leading dot asks for hidden names, which
/// the walk leaves out, so it lists the workspace instead.
pub(crate) fn searches(token: &Token) -> bool {
    token.root == Root::Workspace
        && !token.query.is_empty()
        && !token.query.contains('/')
        && !token.query.starts_with('.')
}

/// The rows a path token offers.
///
/// `root` is the folder the token is rooted in: the workspace for `@`, the home
/// directory for `~/`. A query with a `/` lists the folder it names, a token
/// that [`searches`] reads `index`, the workspace walk, and anything else lists
/// the root itself.
pub(crate) fn path_matches(token: &Token, root: &Path, index: Option<&Index>) -> Vec<Entry> {
    let paths = match token.query.rsplit_once('/') {
        Some((folder, fragment)) => listing(root, folder, fragment),
        None if searches(token) => match index {
            Some(index) => index.matches(&token.query),
            // The caller walks the workspace before a search; without a walk
            // there is nothing to search yet.
            None => Vec::new(),
        },
        None => listing(root, "", &token.query),
    };
    paths.into_iter().map(path_entry).collect()
}

/// One popup row for a path.
fn path_entry(path: String) -> Entry {
    let description = if path.ends_with('/') { "folder" } else { "file" };
    Entry {
        name: path,
        argument_hint: None,
        description: description.to_string(),
        group: Group::Path,
        shadowed: false,
    }
}

/// The entries of `root/folder` whose name matches `fragment`, as paths
/// relative to `root`.
fn listing(root: &Path, folder: &str, fragment: &str) -> Vec<String> {
    let relative = Path::new(folder);
    if relative
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Vec::new();
    }
    let Ok(base) = root.join(relative).canonicalize() else {
        return Vec::new();
    };
    let Ok(canonical_root) = root.canonicalize() else {
        return Vec::new();
    };
    if !base.starts_with(&canonical_root) {
        return Vec::new();
    }
    let Ok(reader) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let show_hidden = fragment.starts_with('.');
    let prefix = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    let mut scored: Vec<(i32, String)> = Vec::new();
    for entry in reader.take(MAX_LISTING).flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !safe_name(&name) || (name.starts_with('.') && !show_hidden) {
            continue;
        }
        let Some(hit) = crate::fuzzy::find(fragment, &name) else {
            continue;
        };
        // A symlink to a folder lists as a folder, read through the link.
        let folder_entry = entry.path().is_dir();
        let mut path = format!("{prefix}{name}");
        if folder_entry {
            path.push('/');
        }
        scored.push((hit.score, path));
    }
    scored.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| right.ends_with('/').cmp(&left.ends_with('/')))
            .then_with(|| left.cmp(right))
    });
    scored.into_iter().take(MAX_ROWS).map(|(_, path)| path).collect()
}

/// A relative path with `/` between its parts, or nothing when a part cannot
/// go back into the draft as written.
fn slash_path(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if !safe_name(part) {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

/// The last part of a slash path, without the folder's trailing slash.
fn file_name(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Whether a name can go back into the draft as written: a control character
/// draws as nothing, and a quote or a backslash would end or escape the
/// quoted form.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|character| character.is_control() || matches!(character, '"' | '\\'))
}

#[cfg(test)]
#[path = "mentions_tests.rs"]
mod tests;
