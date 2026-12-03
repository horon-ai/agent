//! Structural code queries over tree-sitter grammars, built on `ast-grep-core`.
//!
//! Three consumers share this crate: the `ast_grep`/`ast_edit` tools, the
//! structural `read` summary, and `hashline_edit`'s block-expansion mode. They
//! all need the same language table and the same tree walk, so it lives here
//! rather than in a tool module.

pub mod summary;

pub use summary::{Segment, summarize};

use anyhow::{Result, anyhow};
use ast_grep_core::AstGrep;
use ast_grep_core::language::Language;
use ast_grep_core::matcher::{Pattern, PatternBuilder, PatternError};
use ast_grep_core::meta_var::MetaVariable;
use ast_grep_core::tree_sitter::{LanguageExt, StrDoc, TSLanguage};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

/// Languages this crate can parse. Anything else is reported as unsupported
/// rather than silently parsed as another grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
}

impl Lang {
    /// Resolves a language from a file extension. Unknown extensions return
    /// `None`, so callers can skip a file instead of guessing.
    pub fn from_path<P: AsRef<Path>>(path: P) -> Option<Self> {
        Self::from_extension(path.as_ref().extension()?.to_str()?)
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        if extension.eq_ignore_ascii_case("rs") {
            Some(Self::Rust)
        } else if extension.eq_ignore_ascii_case("ts")
            || extension.eq_ignore_ascii_case("mts")
            || extension.eq_ignore_ascii_case("cts")
        {
            Some(Self::TypeScript)
        } else if extension.eq_ignore_ascii_case("tsx") {
            Some(Self::Tsx)
        } else if extension.eq_ignore_ascii_case("js")
            || extension.eq_ignore_ascii_case("jsx")
            || extension.eq_ignore_ascii_case("mjs")
            || extension.eq_ignore_ascii_case("cjs")
        {
            Some(Self::JavaScript)
        } else if extension.eq_ignore_ascii_case("py") {
            Some(Self::Python)
        } else if extension.eq_ignore_ascii_case("go") {
            Some(Self::Go)
        } else {
            None
        }
    }

    /// Resolves a language from the name a caller wrote (`rust`, `tsx`, …).
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("rust") || name.eq_ignore_ascii_case("rs") {
            Some(Self::Rust)
        } else if name.eq_ignore_ascii_case("typescript") || name.eq_ignore_ascii_case("ts") {
            Some(Self::TypeScript)
        } else if name.eq_ignore_ascii_case("tsx") {
            Some(Self::Tsx)
        } else if name.eq_ignore_ascii_case("javascript")
            || name.eq_ignore_ascii_case("js")
            || name.eq_ignore_ascii_case("jsx")
        {
            Some(Self::JavaScript)
        } else if name.eq_ignore_ascii_case("python") || name.eq_ignore_ascii_case("py") {
            Some(Self::Python)
        } else if name.eq_ignore_ascii_case("go") || name.eq_ignore_ascii_case("golang") {
            Some(Self::Go)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
        }
    }

    fn ts_language(self) -> TSLanguage {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }
}

impl Language for Lang {
    fn kind_to_id(&self, kind: &str) -> u16 {
        self.ts_language().id_for_node_kind(kind, /* named */ true)
    }

    fn field_to_id(&self, field: &str) -> Option<u16> {
        self.ts_language().field_id_for_name(field).map(|id| id.get())
    }

    fn build_pattern(&self, builder: &PatternBuilder) -> Result<Pattern, PatternError> {
        builder.build(|source| StrDoc::try_new(source, *self))
    }

    /// Grammars whose identifiers reject `$` cannot parse a pattern verbatim,
    /// so ast-grep swaps the sigil for a character the grammar accepts.
    fn expando_char(&self) -> char {
        match self {
            // `µ` is a `XID_Start` letter, accepted by every grammar here.
            Self::Rust | Self::Python | Self::Go => 'µ',
            Self::TypeScript | Self::Tsx | Self::JavaScript => '$',
        }
    }

    fn pre_process_pattern<'q>(&self, query: &'q str) -> Cow<'q, str> {
        let expando = self.expando_char();
        if expando == '$' {
            return Cow::Borrowed(query);
        }
        pre_process_pattern(expando, query)
    }
}

/// Rewrites metavariable sigils to `expando` where the grammar needs another
/// character: `$A`, `$$A`, `$$$A` and the anonymous `$$$` all become `expando`
/// sequences, while a `$` that is literal syntax (`"$HOME"`, `"${x}"`) stays.
fn pre_process_pattern(expando: char, query: &str) -> Cow<'_, str> {
    if !query.contains('$') {
        return Cow::Borrowed(query);
    }
    let mut output = String::with_capacity(query.len());
    let mut dollars = 0usize;
    for c in query.chars() {
        if c == '$' {
            dollars += 1;
            continue;
        }
        let replace = matches!(c, 'A'..='Z' | '_') || dollars == 3;
        let sigil = if replace { expando } else { '$' };
        output.extend(std::iter::repeat_n(sigil, dollars));
        dollars = 0;
        output.push(c);
    }
    let sigil = if dollars == 3 { expando } else { '$' };
    output.extend(std::iter::repeat_n(sigil, dollars));
    Cow::Owned(output)
}

impl LanguageExt for Lang {
    fn get_ts_language(&self) -> TSLanguage {
        self.ts_language()
    }
}

/// One structural match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// 1-based first line of the match.
    pub start_line: usize,
    /// 1-based last line of the match.
    pub end_line: usize,
    pub text: String,
    /// Named metavariables, sorted by name.
    pub captures: BTreeMap<String, String>,
}

fn doc_for(source: &str, lang: Lang) -> Result<AstGrep<StrDoc<Lang>>> {
    let doc = StrDoc::try_new(source, lang).map_err(|error| anyhow!("{error}"))?;
    Ok(AstGrep::doc(doc))
}

fn compile(pattern: &str, lang: Lang) -> Result<Pattern> {
    Pattern::try_new(pattern, lang).map_err(|error| anyhow!("{error}"))
}

fn match_from(node: ast_grep_core::NodeMatch<'_, StrDoc<Lang>>) -> Match {
    let matched = node.get_node();
    let mut captures = BTreeMap::new();
    for variable in node.get_env().get_matched_variables() {
        match variable {
            MetaVariable::Capture(name, _) => {
                if let Some(found) = node.get_env().get_match(&name) {
                    captures.insert(name, found.text().to_string());
                }
            }
            MetaVariable::MultiCapture(name) => {
                let parts: Vec<String> = node
                    .get_env()
                    .get_multiple_matches(&name)
                    .iter()
                    .map(|node| node.text().to_string())
                    .collect();
                if !parts.is_empty() {
                    captures.insert(name, parts.join(", "));
                }
            }
            _ => {}
        }
    }
    Match {
        start_line: matched.start_pos().line() + 1,
        end_line: matched.end_pos().line() + 1,
        text: matched.text().to_string(),
        captures,
    }
}

/// Pre-compiled structural pattern for reuse across many source files.
#[derive(Clone)]
pub struct CompiledPattern {
    lang: Lang,
    pattern: Pattern,
}

impl CompiledPattern {
    pub fn new(pattern: &str, lang: Lang) -> Result<Self> {
        Ok(Self {
            lang,
            pattern: compile(pattern, lang)?,
        })
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// Finds every non-overlapping match in `source`, in source order.
    pub fn find(&self, source: &str) -> Vec<Match> {
        let Ok(doc) = doc_for(source, self.lang) else {
            return Vec::new();
        };
        doc.root().find_all(&self.pattern).map(match_from).collect()
    }

    /// Rewrites every match in `source` with `template`.
    pub fn rewrite(&self, source: &str, template: &str) -> Result<(String, usize)> {
        let doc = doc_for(source, self.lang)?;
        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for found in doc.root().find_all(&self.pattern) {
            // The replaced range stops where the pattern's meaning stops, so a
            // trailing terminator the pattern never named (`;`, `,`) survives the
            // rewrite. Regenerating the whole matched node would delete it.
            let range = ast_grep_core::replacer::Replacer::get_replaced_range(template, &found, &self.pattern);
            let text = ast_grep_core::replacer::Replacer::generate_replacement(template, &found);
            let text = String::from_utf8(text).map_err(|error| anyhow!("replacement is not UTF-8: {error}"))?;
            replacements.push((range.start, range.end, text));
        }
        if replacements.is_empty() {
            return Ok((source.to_string(), 0));
        }
        replacements.sort_by_key(|(start, _, _)| *start);
        for pair in replacements.windows(2) {
            if pair[0].1 > pair[1].0 {
                return Err(anyhow!("Overlapping replacements detected; refine the pattern."));
            }
        }
        let mut output = String::with_capacity(source.len());
        let mut cursor = 0usize;
        for (start, end, text) in &replacements {
            output.push_str(&source[cursor..*start]);
            output.push_str(text);
            cursor = *end;
        }
        output.push_str(&source[cursor..]);
        Ok((output, replacements.len()))
    }
}

/// Finds every non-overlapping match of `pattern`, in source order.
pub fn find(source: &str, lang: Lang, pattern: &str) -> Result<Vec<Match>> {
    Ok(CompiledPattern::new(pattern, lang)?.find(source))
}

/// Rewrites every match of `pattern` with `template`.
///
/// Overlapping matches are refused: applying both would need an arbitrary
/// ordering rule, and a half-rewritten file is worse than an error.
pub fn rewrite(source: &str, lang: Lang, pattern: &str, template: &str) -> Result<(String, usize)> {
    CompiledPattern::new(pattern, lang)?.rewrite(source, template)
}

/// Kinds that should win over a smaller inner block for `block` expansion.
const STRONG_KINDS: &[&str] = &[
    "function_item",
    "function_definition",
    "function_declaration",
    "method_definition",
    "method_declaration",
    "constructor_declaration",
    "impl_item",
    "class_definition",
    "class_declaration",
    "interface_declaration",
    "struct_item",
    "enum_item",
];

const WEAK_KINDS: &[&str] = &[
    "block",
    "statement_block",
    "declaration_list",
    "body",
    "module",
    "source_file",
];

fn kind_rank(kind: &str) -> u8 {
    if STRONG_KINDS.contains(&kind) {
        0
    } else if WEAK_KINDS.contains(&kind) {
        1
    } else {
        2
    }
}

/// Finds the enclosing multi-line block for a 1-based line: the smallest node
/// that starts on or contains the line, preferring function/impl/class kinds
/// over their bodies.
pub fn enclosing_block(source: &str, lang: Lang, line: usize) -> Option<(usize, usize)> {
    if line == 0 {
        return None;
    }
    let doc = doc_for(source, lang).ok()?;
    let target = line - 1;
    let mut best: Option<(u8, usize, usize, usize)> = None;
    walk_enclosing(doc.root(), target, &mut best);
    best.map(|(_, _, start, end)| (start + 1, end + 1))
}

fn walk_enclosing(
    node: ast_grep_core::Node<'_, StrDoc<Lang>>,
    target: usize,
    best: &mut Option<(u8, usize, usize, usize)>,
) {
    let start = node.start_pos().line();
    let end = node.end_pos().line();
    if start > target || end < target || end <= start {
        return;
    }
    if node.is_named() {
        let rank = kind_rank(node.kind().as_ref());
        let candidate = (rank, end - start, start, end);
        *best = match *best {
            None => Some(candidate),
            Some(current) => {
                let better = rank < current.0 || (rank == current.0 && candidate.1 < current.1);
                Some(if better { candidate } else { current })
            }
        };
    }
    for child in node.children() {
        walk_enclosing(child, target, best);
    }
}

/// Language names accepted by [`Lang::from_name`], for error messages.
pub fn supported_names() -> &'static [&'static str] {
    &["rust", "typescript", "tsx", "javascript", "python", "go"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_reports_captures_and_lines() {
        let source = "fn a() {\n    foo(1, 2);\n}\n";
        let found = find(source, Lang::Rust, "foo($A, $B)").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].start_line, 2);
        assert_eq!(found[0].end_line, 2);
        assert_eq!(found[0].captures.get("A").map(String::as_str), Some("1"));
        assert_eq!(found[0].captures.get("B").map(String::as_str), Some("2"));
        assert_eq!(found[0].text, "foo(1, 2)");
    }

    #[test]
    fn find_rejects_an_empty_pattern() {
        assert!(find("fn a() {}", Lang::Rust, "").is_err());
    }

    #[test]
    fn find_matches_metavariables_in_python_and_go() {
        let python = "def f(a):\n    print(a)\n    print(1)\n";
        let found = find(python, Lang::Python, "print($A)").unwrap();
        let lines: Vec<(usize, &str)> = found.iter().map(|m| (m.start_line, m.text.as_str())).collect();
        assert_eq!(lines, vec![(2, "print(a)"), (3, "print(1)")]);
        assert_eq!(found[0].captures.get("A").map(String::as_str), Some("a"));

        let go = "package main\n\nfunc f(a, b int) int {\n\treturn a - b\n}\n";
        let found = find(go, Lang::Go, "return $A").unwrap();
        let lines: Vec<(usize, &str)> = found.iter().map(|m| (m.start_line, m.text.as_str())).collect();
        assert_eq!(lines, vec![(4, "return a - b")]);
        assert_eq!(found[0].captures.get("A").map(String::as_str), Some("a - b"));
    }

    #[test]
    fn rewrite_replaces_every_match() {
        let source = "fn a() {\n    foo(1);\n    foo(2);\n}\n";
        let (rewritten, count) = rewrite(source, Lang::Rust, "foo($A)", "bar($A)").unwrap();
        assert_eq!(count, 2);
        assert_eq!(rewritten, "fn a() {\n    bar(1);\n    bar(2);\n}\n");
    }

    #[test]
    fn rewrite_keeps_the_statement_terminator() {
        let source = "function f(a: number, b: number): number {\n  return a - b;\n}\n";
        let (rewritten, count) = rewrite(source, Lang::TypeScript, "return a - b;", "return a - b;").unwrap();
        assert_eq!(count, 1);
        assert_eq!(rewritten, source);

        // The pattern need not name the terminator for it to survive.
        let (rewritten, count) = rewrite(source, Lang::TypeScript, "return $A", "return $A").unwrap();
        assert_eq!(count, 1);
        assert_eq!(rewritten, source);
    }

    #[test]
    fn compiled_pattern_reuses_across_sources_and_case_insensitive_paths() {
        assert_eq!(Lang::from_path("src/MAIN.RS"), Some(Lang::Rust));
        assert_eq!(Lang::from_extension("TSX"), Some(Lang::Tsx));
        let compiled = CompiledPattern::new("foo($A)", Lang::Rust).unwrap();
        assert_eq!(compiled.lang(), Lang::Rust);
        assert_eq!(compiled.find("fn a() {\n    foo(1);\n}\n")[0].text, "foo(1)");
        assert_eq!(compiled.find("fn b() {\n    foo(2);\n}\n")[0].text, "foo(2)");
        let (rewritten, count) = compiled.rewrite("fn c() {\n    foo(3);\n}\n", "bar($A)").unwrap();
        assert_eq!(count, 1);
        assert_eq!(rewritten, "fn c() {\n    bar(3);\n}\n");
    }

    #[test]
    fn enclosing_block_prefers_the_function_over_its_body() {
        let source =
            "fn a() {\n    let x = 1;\n    let y = 2;\n}\n\nfn b() {\n    if true {\n        let z = 3;\n    }\n}\n";
        assert_eq!(enclosing_block(source, Lang::Rust, 1), Some((1, 4)));
        assert_eq!(enclosing_block(source, Lang::Rust, 8), Some((6, 10)));
    }

    #[test]
    fn summarize_elides_a_long_body() {
        let source = "impl S {\n    fn a() {\n        let a = 1;\n        let b = 2;\n        let c = 3;\n        let d = 4;\n    }\n}\n\nfn b() {\n    let a = 1;\n    let b = 2;\n    let c = 3;\n    let d = 4;\n    let e = 5;\n}\n";
        let segments = summarize(source, Lang::Rust, 4).expect("long bodies should be elided");
        assert_eq!(
            segments,
            vec![
                Segment {
                    kept: true,
                    start_line: 1,
                    end_line: 1,
                },
                Segment {
                    kept: false,
                    start_line: 2,
                    end_line: 7,
                },
                Segment {
                    kept: true,
                    start_line: 8,
                    end_line: 10,
                },
                Segment {
                    kept: false,
                    start_line: 11,
                    end_line: 15,
                },
                Segment {
                    kept: true,
                    start_line: 16,
                    end_line: 16,
                },
            ]
        );
    }

    #[test]
    fn summarize_returns_none_for_a_small_file() {
        assert!(summarize("fn a() {\n    let x = 1;\n}\n", Lang::Rust, 4).is_none());
    }
}
