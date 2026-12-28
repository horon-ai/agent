//! The token under the caret that opens an inline list.
//!
//! Two kinds of token open the popup anywhere in the draft, not only at its
//! start: a `/skill:` address, whose chosen row is written in its place and
//! drawn there as a skill block, and a path mention, whose chosen row replaces
//! the token with the path.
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
use crate::fuzzy::composed;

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
    /// A `/skill:` address; the row is written in its place as a skill block.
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

/// The token that ends at the caret, read directly from a character slice so
/// non-matching frames allocate nothing.
pub(crate) fn token_at_chars(chars: &[char], offset: usize, line_start: bool) -> Option<Token> {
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
        let inside = &chars[quote + 1..];
        if quote >= 1 && chars[quote - 1] == '@' && opens_at(quote - 1) {
            return Some(Token {
                kind: Kind::Path,
                root: Root::Workspace,
                quoted: true,
                start: offset + quote - 1,
                end,
                query: inside.iter().collect(),
            });
        }
        if opens_at(quote)
            && let Some(rest) = inside.strip_prefix(&['~', '/'])
        {
            return Some(Token {
                kind: Kind::Path,
                root: Root::Home,
                quoted: true,
                start: offset + quote,
                end,
                query: rest.iter().collect(),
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
    let word = &chars[word_start..];
    let start = offset + word_start;
    if word.contains(&'"') {
        return None;
    }
    if let Some(rest) = word.strip_prefix(&['@']) {
        return Some(Token {
            kind: Kind::Path,
            root: Root::Workspace,
            quoted: false,
            start,
            end,
            query: rest.iter().collect(),
        });
    }
    if let Some(rest) = word.strip_prefix(&['~', '/']) {
        return Some(Token {
            kind: Kind::Path,
            root: Root::Home,
            quoted: false,
            start,
            end,
            query: rest.iter().collect(),
        });
    }
    if let Some(rest) = word.strip_prefix(&['/'])
        && rest.starts_with(&['s', 'k', 'i', 'l', 'l', ':'])
    {
        return Some(Token {
            kind: Kind::Skill,
            root: Root::Workspace,
            quoted: false,
            start,
            end,
            query: rest.iter().collect(),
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

/// The skill rows a `/skill:` token offers, best match first, and the skill
/// the token already spells out in full ahead of the rest, so `enter` on a
/// finished address sends the draft rather than taking another row.
pub(crate) fn skill_matches(entries: &[Entry], token: &Token) -> Vec<Entry> {
    let matches = if entries.iter().all(|entry| entry.group == Group::Skill) {
        crate::help::popup_matches(entries, &token.query)
    } else {
        let skills: Vec<Entry> = entries
            .iter()
            .filter(|entry| entry.group == Group::Skill)
            .cloned()
            .collect();
        crate::help::popup_matches(&skills, &token.query)
    };
    crate::help::named_first(matches, &token.query)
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
        let query = &*composed(query);
        let mut scored: Vec<(i32, &str)> = self
            .paths
            .iter()
            .filter_map(|path| {
                let spelled = composed(path);
                match crate::fuzzy::score(query, file_name(&spelled)) {
                    Some(score) => Some((score.saturating_add(NAME_BONUS), path.as_str())),
                    None => crate::fuzzy::score(query, &spelled).map(|score| (score, path.as_str())),
                }
            })
            .collect();
        let cmp = |(left_score, left): &(i32, &str), (right_score, right): &(i32, &str)| {
            right_score
                .cmp(left_score)
                .then_with(|| left.len().cmp(&right.len()))
                .then_with(|| left.cmp(right))
        };
        if scored.len() > MAX_ROWS {
            scored.select_nth_unstable_by(MAX_ROWS, cmp);
            scored.truncate(MAX_ROWS);
        }
        scored.sort_unstable_by(cmp);
        scored.into_iter().map(|(_, path)| path.to_string()).collect()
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
pub(crate) fn path_matches(
    token: &Token,
    root: &Path,
    index: Option<&Index>,
    lang: horon_agent_tool_types::Language,
) -> Vec<Entry> {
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
    paths.into_iter().map(|path| path_entry(path, lang)).collect()
}

/// One popup row for a path, keeping exact English descriptions for `Language::En`.
fn path_entry(path: String, lang: horon_agent_tool_types::Language) -> Entry {
    use horon_agent_tool_types::Language as L;
    let is_folder = path.ends_with('/');
    let description = match (lang, is_folder) {
        (L::En, true) => "folder",
        (L::En, false) => "file",
        (L::Ko, true) => "폴더",
        (L::Ko, false) => "파일",
        (L::Jp, true) => "フォルダ",
        (L::Jp, false) => "ファイル",
        (L::Zh, true) => "文件夹",
        (L::Zh, false) => "文件",
        (L::Es, true) => "carpeta",
        (L::Es, false) => "archivo",
    };
    Entry {
        name: path,
        argument_hint: None,
        description: description.to_string(),
        group: Group::Path,
        shadowed: false,
    }
}

/// Compare two entry names as they sort once formatted (folders with a trailing `/`).
fn cmp_entry_name(left: &str, right: &str, is_dir: bool) -> std::cmp::Ordering {
    if is_dir {
        left.as_bytes()
            .iter()
            .chain(std::iter::once(&b'/'))
            .cmp(right.as_bytes().iter().chain(std::iter::once(&b'/')))
    } else {
        left.cmp(right)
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
    let mut scored: Vec<(i32, bool, String)> = Vec::new();
    for entry in reader.take(MAX_LISTING).flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !safe_name(&name) || (name.starts_with('.') && !show_hidden) {
            continue;
        }
        let Some(score) = crate::fuzzy::score(&composed(fragment), &composed(&name)) else {
            continue;
        };
        // Avoid `stat()` for regular files/directories via `d_type`; follow
        // symlinks so a symlink to a folder still lists as a folder.
        let folder_entry = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => entry.path().is_dir(),
        };
        scored.push((score, folder_entry, name));
    }
    let cmp = |(left_score, left_dir, left_name): &(i32, bool, String),
               (right_score, right_dir, right_name): &(i32, bool, String)| {
        right_score
            .cmp(left_score)
            .then_with(|| right_dir.cmp(left_dir))
            .then_with(|| cmp_entry_name(left_name, right_name, *left_dir))
    };
    if scored.len() > MAX_ROWS {
        scored.select_nth_unstable_by(MAX_ROWS, cmp);
        scored.truncate(MAX_ROWS);
    }
    scored.sort_unstable_by(cmp);
    scored
        .into_iter()
        .map(|(_, is_dir, name)| {
            if folder.is_empty() && !is_dir {
                return name;
            }
            let mut path = String::with_capacity(
                folder.len() + usize::from(!folder.is_empty()) + name.len() + usize::from(is_dir),
            );
            if !folder.is_empty() {
                path.push_str(folder);
                path.push('/');
            }
            path.push_str(&name);
            if is_dir {
                path.push('/');
            }
            path
        })
        .collect()
}

/// A relative path with `/` between its parts, or nothing when a part cannot
/// go back into the draft as written.
fn slash_path(relative: &Path) -> Option<String> {
    let mut out = String::with_capacity(relative.as_os_str().len());
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if !safe_name(part) {
            return None;
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(part);
    }
    Some(out)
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
mod tests {
    use super::*;
    use horon_agent_tool_types::Language;

    #[test]
    fn a_name_stored_in_pieces_is_found_by_typing_whole_letters() {
        let stored = "\u{1100}\u{1173}\u{11af}.txt";
        let dir = tempfile::TempDir::new().expect("temp dir");
        std::fs::write(dir.path().join(stored), "x").expect("file");
        let index = Index {
            root: dir.path().to_path_buf(),
            paths: vec![stored.to_string()],
        };
        assert_eq!(index.matches("글"), [stored]);
        assert_eq!(listing(dir.path(), "", "글"), [stored]);
    }

    #[test]
    fn path_mention_descriptions_preserve_english_and_localize_korean() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        std::fs::create_dir(dir.path().join("docs")).expect("folder");
        std::fs::write(dir.path().join("readme.md"), "hi").expect("file");
        let token = Token {
            kind: Kind::Path,
            root: Root::Workspace,
            quoted: false,
            start: 0,
            end: 1,
            query: String::new(),
        };
        let en = path_matches(&token, dir.path(), None, Language::En);
        assert!(
            en.iter().any(|e| e.name == "docs/" && e.description == "folder"),
            "{en:?}"
        );
        assert!(
            en.iter().any(|e| e.name == "readme.md" && e.description == "file"),
            "{en:?}"
        );

        let ko = path_matches(&token, dir.path(), None, Language::Ko);
        assert!(
            ko.iter().any(|e| e.name == "docs/" && e.description == "폴더"),
            "{ko:?}"
        );
        assert!(
            ko.iter().any(|e| e.name == "readme.md" && e.description == "파일"),
            "{ko:?}"
        );
    }
}
