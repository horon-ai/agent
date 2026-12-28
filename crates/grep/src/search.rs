//! Exact search: which lines of a workspace match, grouped by the code around
//! them.

use crate::args::GrepArgs;
use crate::names;
use crate::structure::{StructureItem, extract_file_structure};
use crate::workspace::{FileEntry, SearchScope, map_files, read_text_file};
use anyhow::{Result, anyhow};
use memchr::memmem::Finder;
use regex::{Regex, RegexBuilder};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const OTHER_SYMBOLS_LIMIT: usize = 4;
const DENSE_MATCH_LIMITED_GROUPING_THRESHOLD: usize = 12;
const DENSE_MATCH_SKIP_STRUCTURE_THRESHOLD: usize = 24;
const DENSE_GROUPS_LIMIT: usize = 8;
const DENSE_OTHER_SYMBOLS_LIMIT: usize = 2;
const MAX_MATCH_LINE_CHARS: usize = 240;
const MATCH_LINE_PREFIX_CONTEXT_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepResult {
    pub query: String,
    pub regex: bool,
    pub root: String,
    pub files: Vec<FileMatches>,
    pub total_files: usize,
    pub total_matches: usize,
    /// How many text files the search read.
    pub searched_files: usize,
    /// How many files matched the path scope but were skipped as binary/unreadable.
    pub skipped_binary: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatches {
    pub path: String,
    /// Hex of the raw relative path bytes when the name is not valid UTF-8,
    /// so consumers can address the real file. `None` otherwise.
    pub path_bytes: Option<String>,
    pub language: String,
    pub role: String,
    pub matches: Vec<LineMatch>,
    pub groups: Vec<MatchGroup>,
    pub total_symbols: usize,
    pub matched_symbol_count: usize,
    pub other_symbols: Vec<StructureItem>,
    pub other_symbols_omitted_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    pub line_number: usize,
    pub line_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchGroup {
    pub kind: String,
    pub label: String,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    match_indices: Vec<usize>,
}

impl MatchGroup {
    pub fn resolved_matches<'a>(&'a self, matches: &'a [LineMatch]) -> impl Iterator<Item = &'a LineMatch> + 'a {
        self.match_indices.iter().map(move |&idx| &matches[idx])
    }

    #[cfg(test)]
    fn match_count(&self) -> usize {
        self.match_indices.len()
    }
}

pub fn run_grep(root: &Path, args: &GrepArgs) -> Result<GrepResult> {
    run_grep_inner(root, args, None)
}

pub fn run_grep_filtered(
    root: &Path,
    args: &GrepArgs,
    allow_path: &(dyn Fn(&Path) -> bool + Sync),
) -> Result<GrepResult> {
    run_grep_inner(root, args, Some(allow_path))
}

fn run_grep_inner(
    root: &Path,
    args: &GrepArgs,
    allow_path: Option<&(dyn Fn(&Path) -> bool + Sync)>,
) -> Result<GrepResult> {
    let matcher = Matcher::new(&args.query, args.regex)?;
    let scope = SearchScope {
        root,
        file: args.file.as_deref(),
        file_type: args.file_type.as_deref(),
        glob: args.glob.as_deref(),
        hidden: args.hidden,
        no_ignore: args.no_ignore,
        allow_path,
    };
    let searched = AtomicUsize::new(0);
    let skipped_binary = AtomicUsize::new(0);
    let mut files = map_files(&scope, |file| {
        let Some(text) = read_text_file(&file.path) else {
            skipped_binary.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        searched.fetch_add(1, Ordering::Relaxed);
        search_file(file, &text, &matcher, args.paths_only)
    })?;
    // No two files share a display path, so this order is total.
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(GrepResult {
        query: args.query.clone(),
        regex: args.regex,
        root: root.display().to_string(),
        total_files: files.len(),
        total_matches: files.iter().map(|file| file.matches.len()).sum(),
        searched_files: searched.into_inner(),
        skipped_binary: skipped_binary.into_inner(),
        files,
    })
}

fn search_file(entry: &FileEntry, text: &str, matcher: &Matcher, path_only: bool) -> Option<FileMatches> {
    if !matcher.may_match(text) {
        return None;
    }
    let mut found = text.lines().enumerate().filter(|(_, line)| matcher.is_match(line));
    if path_only {
        found.next()?;
        return Some(FileMatches {
            path: entry.display_path(),
            path_bytes: entry.path_bytes_hex(),
            language: String::new(),
            role: String::new(),
            matches: Vec::new(),
            groups: Vec::new(),
            total_symbols: 0,
            matched_symbol_count: 0,
            other_symbols: Vec::new(),
            other_symbols_omitted_count: 0,
        });
    }
    let matches: Vec<LineMatch> = found
        .map(|(idx, line)| LineMatch {
            line_number: idx + 1,
            line_text: matcher.display_line_text(line),
        })
        .collect();
    if matches.is_empty() {
        return None;
    }
    if matches.len() >= DENSE_MATCH_SKIP_STRUCTURE_THRESHOLD {
        return Some(build_dense_file_matches(
            entry.display_path(),
            entry.path_bytes_hex(),
            &entry.path,
            matches,
        ));
    }

    let structure = extract_file_structure(&entry.path, &entry.relative_path, text);
    let grouping = group_matches(&structure.items, &matches);
    Some(FileMatches {
        path: entry.display_path(),
        path_bytes: entry.path_bytes_hex(),
        language: structure.language,
        role: structure.role,
        matches,
        groups: grouping.groups,
        total_symbols: structure.items.len(),
        matched_symbol_count: grouping.matched_symbol_count,
        other_symbols: grouping.other_symbols,
        other_symbols_omitted_count: grouping.other_symbols_omitted_count,
    })
}

fn build_dense_file_matches(
    path: String,
    path_bytes: Option<String>,
    absolute_path: &Path,
    matches: Vec<LineMatch>,
) -> FileMatches {
    FileMatches {
        language: infer_language(absolute_path),
        role: crate::structure::infer_role(&path),
        path,
        path_bytes,
        groups: vec![file_scope_group((0..matches.len()).collect())],
        matches,
        total_symbols: 0,
        matched_symbol_count: 0,
        other_symbols: Vec::new(),
        other_symbols_omitted_count: 0,
    }
}

fn infer_language(path: &Path) -> String {
    match path.extension().and_then(|s| s.to_str()).unwrap_or("") {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" => "javascript",
        "py" => "python",
        "md" => "markdown",
        "json" => "json",
        "yaml" | "yml" => "yaml",
        _ => "text",
    }
    .to_string()
}

enum Matcher {
    Literal {
        text: String,
        finder: Box<Finder<'static>>,
    },
    Regex {
        line: Regex,
        /// The same pattern for a whole text, where it can stand for the lines.
        text: Option<Regex>,
    },
}

impl Matcher {
    fn new(query: &str, regex: bool) -> Result<Self> {
        let spellings = names::spellings(query);
        if !regex && spellings.len() == 1 {
            return Ok(Self::Literal {
                text: query.to_string(),
                finder: Box::new(Finder::new(query).into_owned()),
            });
        }
        let mut line = Regex::new(&if regex { query.to_string() } else { regex::escape(query) }).map_err(|err| {
            anyhow!(
                "invalid regex: {err}\n\nhint: omit regex=true (or escape special characters) to search for this text literally"
            )
        })?;
        // A range such as `[가-힣]` has no meaning for letters in pieces.
        if spellings.len() > 1 && !(regex && query.contains('[')) {
            let either = spellings
                .iter()
                .map(|text| {
                    if regex {
                        format!("(?:{text})")
                    } else {
                        regex::escape(text)
                    }
                })
                .collect::<Vec<_>>()
                .join("|");
            line = Regex::new(&either)?;
        }
        let query = line.as_str().to_string();
        let query = query.as_str();
        let text = match RegexBuilder::new(query).multi_line(true).crlf(true).build() {
            Ok(text) if holds_for_text(query) => Some(text),
            _ => None,
        };
        Ok(Self::Regex { line, text })
    }

    /// Whether any line of `text` can match. Most files have none, and one look
    /// at the whole text is much faster than one at each line.
    fn may_match(&self, text: &str) -> bool {
        match self {
            Self::Literal { finder, .. } => finder.find(text.as_bytes()).is_some(),
            Self::Regex { text: whole, .. } => {
                whole.as_ref().is_none_or(|regex| regex.is_match(text)) || has_lone_return(text.as_bytes())
            }
        }
    }

    fn is_match(&self, line: &str) -> bool {
        match self {
            Self::Literal { finder, .. } => finder.find(line.as_bytes()).is_some(),
            Self::Regex { line: regex, .. } => regex.is_match(line),
        }
    }

    fn display_line_text(&self, line: &str) -> String {
        compact_match_line(line, self.first_match_span(line))
    }

    fn first_match_span(&self, line: &str) -> Option<(usize, usize)> {
        match self {
            Self::Literal { text, finder } => finder.find(line.as_bytes()).map(|start| (start, start + text.len())),
            Self::Regex { line: regex, .. } => regex.find(line).map(|found| (found.start(), found.end())),
        }
    }
}

/// Whether a carriage return stands anywhere but before a newline. It is part of
/// a line then, which `.` does not match in a pattern for a whole text.
fn has_lone_return(text: &[u8]) -> bool {
    memchr::memchr_iter(b'\r', text).any(|at| text.get(at + 1) != Some(&b'\n'))
}

/// Whether a pattern that matches a line also matches a text with that line,
/// once `^` and `$` stand for the ends of lines.
///
/// `\A` and `\z` stand for the ends of the text in any mode, and a group such as
/// `(?-m)` turns the mode off again.
fn holds_for_text(pattern: &str) -> bool {
    let turns_off = |(at, _): (usize, &str)| {
        pattern[at + 2..]
            .chars()
            .take_while(|flag| flag.is_ascii_alphabetic() || *flag == '-')
            .any(|flag| flag == '-')
    };
    !pattern.contains("\\A") && !pattern.contains("\\z") && !pattern.match_indices("(?").any(turns_off)
}

fn compact_match_line(line: &str, match_span: Option<(usize, usize)>) -> String {
    let char_count = line.chars().count();
    if char_count <= MAX_MATCH_LINE_CHARS {
        return line.to_string();
    }

    let (match_start, match_end) = match_span.unwrap_or((0, 0));
    let match_start_char = line[..match_start.min(line.len())].chars().count();
    let match_end_char = line[..match_end.min(line.len())].chars().count();
    let match_len_chars = match_end_char.saturating_sub(match_start_char).max(1);

    let start_char = match_start_char.saturating_sub(MATCH_LINE_PREFIX_CONTEXT_CHARS);
    let mut end_char = start_char
        .saturating_add(MAX_MATCH_LINE_CHARS)
        .max(match_start_char.saturating_add(match_len_chars));
    if end_char > char_count {
        end_char = char_count;
    }
    let start_char = end_char.saturating_sub(MAX_MATCH_LINE_CHARS).min(start_char);

    let omitted_prefix = start_char;
    let omitted_suffix = char_count.saturating_sub(end_char);
    let snippet: String = line
        .chars()
        .skip(start_char)
        .take(end_char.saturating_sub(start_char))
        .collect();

    match (omitted_prefix > 0, omitted_suffix > 0) {
        (true, true) => format!(
            "…{} … [truncated: {} chars before, {} chars after]",
            snippet, omitted_prefix, omitted_suffix
        ),
        (true, false) => format!("…{} [truncated: {} chars before]", snippet, omitted_prefix),
        (false, true) => format!("{} … [truncated: {} chars after]", snippet, omitted_suffix),
        (false, false) => snippet,
    }
}

struct GroupingResult {
    groups: Vec<MatchGroup>,
    matched_symbol_count: usize,
    other_symbols: Vec<StructureItem>,
    other_symbols_omitted_count: usize,
}

fn group_matches(items: &[StructureItem], matches: &[LineMatch]) -> GroupingResult {
    let options = if matches.len() >= DENSE_MATCH_LIMITED_GROUPING_THRESHOLD {
        GroupingOptions {
            max_groups: DENSE_GROUPS_LIMIT,
            other_symbols_limit: DENSE_OTHER_SYMBOLS_LIMIT,
        }
    } else {
        GroupingOptions {
            max_groups: usize::MAX,
            other_symbols_limit: OTHER_SYMBOLS_LIMIT,
        }
    };

    group_matches_with_options(items, matches, options)
}

struct GroupingOptions {
    max_groups: usize,
    other_symbols_limit: usize,
}

fn group_matches_with_options(
    items: &[StructureItem],
    matches: &[LineMatch],
    options: GroupingOptions,
) -> GroupingResult {
    let mut symbol_groups = Vec::new();
    let mut matched_indices = Vec::new();
    let mut file_scope_matches = Vec::new();
    let mut item_idx = 0usize;
    let mut last_grouped_item_idx = None;

    for (match_idx, line_match) in matches.iter().enumerate() {
        while item_idx < items.len() && items[item_idx].end_line < line_match.line_number {
            item_idx += 1;
        }

        if let Some(item) = items.get(item_idx)
            && item.start_line <= line_match.line_number
            && line_match.line_number <= item.end_line
        {
            if matched_indices.last().copied() != Some(item_idx) {
                matched_indices.push(item_idx);
                if symbol_groups.len() < options.max_groups {
                    symbol_groups.push(MatchGroup {
                        kind: item.kind.clone(),
                        label: item.label.clone(),
                        start_line: Some(item.start_line),
                        end_line: Some(item.end_line),
                        match_indices: vec![match_idx],
                    });
                    last_grouped_item_idx = Some(item_idx);
                } else {
                    file_scope_matches.push(match_idx);
                    last_grouped_item_idx = None;
                }
            } else if last_grouped_item_idx == Some(item_idx) {
                if let Some(group) = symbol_groups.last_mut() {
                    group.match_indices.push(match_idx);
                }
            } else {
                file_scope_matches.push(match_idx);
            }
        } else {
            file_scope_matches.push(match_idx);
        }
    }

    let mut groups = Vec::with_capacity(symbol_groups.len() + usize::from(!file_scope_matches.is_empty()));
    if !file_scope_matches.is_empty() {
        groups.push(MatchGroup {
            kind: "file-scope".to_string(),
            label: "<file scope>".to_string(),
            start_line: None,
            end_line: None,
            match_indices: file_scope_matches,
        });
    }
    groups.extend(symbol_groups);

    let matched_symbol_count = matched_indices.len();
    let mut other_symbols = Vec::new();
    let mut other_symbols_omitted_count = 0;
    let mut matched_iter = matched_indices.into_iter().peekable();
    for (idx, item) in items.iter().enumerate() {
        if matched_iter.peek().copied() == Some(idx) {
            matched_iter.next();
            continue;
        }
        if other_symbols.len() < options.other_symbols_limit {
            other_symbols.push(item.clone());
        } else {
            other_symbols_omitted_count += 1;
        }
    }

    GroupingResult {
        matched_symbol_count,
        groups,
        other_symbols,
        other_symbols_omitted_count,
    }
}

fn file_scope_group(match_indices: Vec<usize>) -> MatchGroup {
    MatchGroup {
        kind: "file-scope".to_string(),
        label: "<file scope>".to_string(),
        start_line: None,
        end_line: None,
        match_indices,
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
