use super::*;
use crate::args::GrepArgs;
use std::fs;
use tempfile::tempdir;

fn grep_args(query: &str) -> GrepArgs {
    GrepArgs {
        query: query.to_string(),
        ..Default::default()
    }
}

/// The files that match, by name.
fn paths(root: &Path, args: &GrepArgs) -> Vec<String> {
    let result = run_grep(root, args).unwrap();
    result.files.into_iter().map(|file| file.path).collect()
}

#[test]
fn literal_grep_finds_matches_grouped_by_file() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.rs"), "fn auth_status() {}\nlet x = auth_status();\n").unwrap();
    fs::write(dir.path().join("b.rs"), "no match here\n").unwrap();

    let result = run_grep(dir.path(), &grep_args("auth_status")).unwrap();
    assert_eq!(result.total_files, 1);
    assert_eq!(result.total_matches, 2);
    assert_eq!(result.files[0].path, "a.rs");
    assert_eq!(result.files[0].matches[0].line_number, 1);
    assert_eq!(result.files[0].matches[1].line_number, 2);
    assert_eq!(result.files[0].groups.len(), 1);
    assert_eq!(result.files[0].groups[0].label, "auth_status");
}

#[test]
fn regex_grep_works() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.rs"), "auth_status\nauth_message\n").unwrap();

    let mut args = grep_args("auth_.*");
    args.regex = true;

    let result = run_grep(dir.path(), &args).unwrap();
    assert_eq!(result.total_matches, 2);
}

#[test]
fn literal_grep_query_starting_with_dash_is_not_treated_as_flag() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "cargo build --features full\nplain line\n",
    )
    .unwrap();

    let result = run_grep(dir.path(), &grep_args("--features")).unwrap();
    assert_eq!(result.total_matches, 1);
    assert_eq!(result.files[0].path, "Cargo.toml");
}

#[test]
fn invalid_regex_error_suggests_literal_search() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.rs"), "todo_progress(\n").unwrap();

    let mut args = grep_args("todo_progress(");
    args.regex = true;

    let err = run_grep(dir.path(), &args).unwrap_err().to_string();
    assert!(err.contains("invalid regex"), "unexpected error: {err}");
    assert!(err.contains("literally"), "missing hint: {err}");
}

/// The names are ripgrep's, as the tool promises. A name it does not have is an
/// extension.
#[test]
fn a_file_type_is_a_ripgrep_type_or_an_extension() {
    let dir = tempdir().unwrap();
    for name in [
        "a.py", "b.pyi", "c.yml", "c.yaml", "d.ts", "d.tsx", "e.h", "Makefile", "f.foo",
    ] {
        fs::write(dir.path().join(name), "needle\n").unwrap();
    }
    let of = |file_type: &str| {
        let mut args = grep_args("needle");
        args.file_type = Some(file_type.to_string());
        paths(dir.path(), &args)
    };
    assert_eq!(of("python"), ["a.py", "b.pyi"]);
    assert_eq!(of("yaml"), ["c.yaml", "c.yml"]);
    assert_eq!(of("ts"), ["d.ts", "d.tsx"]);
    assert_eq!(of("tsx"), ["d.tsx"]);
    assert_eq!(of("c"), ["e.h"]);
    assert_eq!(of("make"), ["Makefile"]);
    assert_eq!(of(".foo"), ["f.foo"]);
    assert_eq!(of("Python, foo"), ["a.py", "b.pyi", "f.foo"]);
    assert!(of("rust").is_empty());
}

#[test]
fn a_byte_order_mark_is_not_part_of_the_text() {
    let dir = tempdir().unwrap();
    let utf16 = |unit: fn(u16) -> [u8; 2]| {
        "\u{FEFF}첫 줄\nneedle 끝\n"
            .encode_utf16()
            .flat_map(unit)
            .collect::<Vec<u8>>()
    };
    fs::write(dir.path().join("big.txt"), utf16(u16::to_be_bytes)).unwrap();
    fs::write(dir.path().join("little.txt"), utf16(u16::to_le_bytes)).unwrap();
    fs::write(dir.path().join("marked.txt"), "\u{FEFF}needle first\n").unwrap();

    let mut args = grep_args("^needle");
    args.regex = true;
    let result = run_grep(dir.path(), &args).unwrap();
    let found: Vec<_> = result
        .files
        .iter()
        .map(|file| {
            (
                file.path.as_str(),
                file.matches[0].line_number,
                file.matches[0].line_text.as_str(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("big.txt", 2, "needle 끝"),
            ("little.txt", 2, "needle 끝"),
            ("marked.txt", 1, "needle first")
        ]
    );
}

#[test]
fn file_type_filter_works() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.rs"), "auth_status\n").unwrap();
    fs::write(dir.path().join("a.txt"), "auth_status\n").unwrap();

    let mut args = grep_args("auth_status");
    args.file_type = Some("rs".to_string());

    let result = run_grep(dir.path(), &args).unwrap();
    assert_eq!(result.total_files, 1);
    assert_eq!(result.files[0].path, "a.rs");
}

#[test]
fn glob_filter_works() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/tool")).unwrap();
    fs::create_dir_all(dir.path().join("src/other")).unwrap();
    fs::write(dir.path().join("src/tool/a.rs"), "auth_status\n").unwrap();
    fs::write(dir.path().join("src/other/b.rs"), "auth_status\n").unwrap();

    let mut args = grep_args("auth_status");
    args.glob = Some("src/tool/*".to_string());

    let result = run_grep(dir.path(), &args).unwrap();
    assert_eq!(result.total_files, 1);
    assert_eq!(result.files[0].path, "src/tool/a.rs");
}

#[test]
fn grep_groups_matches_by_enclosing_symbol_and_keeps_other_structure_summary() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("a.rs"),
        concat!(
            "fn render_status_bar() {\n",
            "    let status = auth_status();\n",
            "    ui.label(auth_status().to_string());\n",
            "}\n\n",
            "fn draw_header() {}\n\n",
            "fn auth_status() -> AuthStatus {\n",
            "    auth_status_impl()\n",
            "}\n",
        ),
    )
    .unwrap();

    let result = run_grep(dir.path(), &grep_args("auth_status")).unwrap();
    let file = &result.files[0];
    assert_eq!(file.total_symbols, 3);
    assert_eq!(file.matched_symbol_count, 2);
    assert_eq!(file.groups.len(), 2);
    assert_eq!(file.groups[0].label, "render_status_bar");
    assert_eq!(file.groups[0].match_count(), 2);
    assert_eq!(file.groups[1].label, "auth_status");
    assert_eq!(file.groups[1].match_count(), 2);
    assert_eq!(file.other_symbols.len(), 1);
    assert_eq!(file.other_symbols[0].label, "draw_header");
}

#[test]
fn grep_uses_file_scope_group_when_no_symbol_encloses_match() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "AUTH_STATUS=ok\nnot interesting\n").unwrap();

    let result = run_grep(dir.path(), &grep_args("AUTH_STATUS")).unwrap();
    let file = &result.files[0];
    assert_eq!(file.groups.len(), 1);
    assert_eq!(file.groups[0].label, "<file scope>");
    assert_eq!(
        file.groups[0]
            .resolved_matches(&file.matches)
            .next()
            .unwrap()
            .line_number,
        1
    );
}

#[test]
fn dense_grep_skips_structure_extraction_and_uses_file_scope_group() {
    let dir = tempdir().unwrap();
    let mut text = String::new();
    for idx in 0..DENSE_MATCH_SKIP_STRUCTURE_THRESHOLD {
        text.push_str(&format!("pub fn item_{idx}() {{}}\n"));
    }
    fs::write(dir.path().join("dense.rs"), text).unwrap();

    let result = run_grep(dir.path(), &grep_args("pub")).unwrap();
    let file = &result.files[0];
    assert_eq!(file.language, "rust");
    assert_eq!(file.total_symbols, 0);
    assert_eq!(file.matched_symbol_count, 0);
    assert_eq!(file.groups.len(), 1);
    assert_eq!(file.groups[0].label, "<file scope>");
    assert_eq!(file.groups[0].match_count(), DENSE_MATCH_SKIP_STRUCTURE_THRESHOLD);
}

#[test]
fn dense_grep_caps_group_count_for_moderately_dense_files() {
    let dir = tempdir().unwrap();
    let mut text = String::new();
    for idx in 0..(DENSE_MATCH_LIMITED_GROUPING_THRESHOLD + 4) {
        text.push_str(&format!("fn auth_match_{idx}() {{ auth_status(); }}\n"));
    }
    fs::write(dir.path().join("moderate.rs"), text).unwrap();

    let result = run_grep(dir.path(), &grep_args("auth_status")).unwrap();
    let file = &result.files[0];
    assert!(file.total_symbols >= DENSE_MATCH_LIMITED_GROUPING_THRESHOLD);
    assert!(file.groups.len() <= DENSE_GROUPS_LIMIT + 1);
    assert_eq!(file.groups[0].label, "<file scope>");
}

#[test]
fn grep_compacts_huge_json_or_transcript_lines_around_the_match() {
    let dir = tempdir().unwrap();
    let huge_line = format!(
        "{{\"event\":\"tool_done\",\"output\":\"{}set_status_notice{}\"}}",
        "a".repeat(900),
        "b".repeat(900)
    );
    fs::write(dir.path().join("timeline.json"), huge_line).unwrap();

    let result = run_grep(dir.path(), &grep_args("set_status_notice")).unwrap();
    let line_text = &result.files[0].matches[0].line_text;

    assert!(line_text.contains("set_status_notice"));
    assert!(line_text.contains("[truncated:"), "{line_text}");
    assert!(
        line_text.chars().count() < 340,
        "line excerpt should stay compact, got {} chars: {line_text}",
        line_text.chars().count()
    );
}

#[test]
fn grep_survives_non_utf8_line_content_in_utf8_named_file() {
    // Regression: this used to exit with "rg json output did not include
    // UTF-8 line text" on the rg fast path while succeeding natively.
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("badcontent.txt"), b"needle_zzz \xff\xfe more\n").unwrap();
    fs::write(dir.path().join("good.txt"), "needle_zzz clean\n").unwrap();

    let result = run_grep(dir.path(), &grep_args("needle_zzz")).unwrap();
    assert_eq!(result.total_files, 2);
    assert_eq!(result.total_matches, 2);
    assert_eq!(result.files[0].path, "badcontent.txt");
    assert!(result.files[0].matches[0].line_text.contains("needle_zzz"));
    assert_eq!(result.files[1].path, "good.txt");
}

#[test]
fn a_regex_sees_each_line_by_itself() {
    let dir = tempdir().unwrap();
    let lines = |text: &str, query: &str| -> Vec<usize> {
        fs::write(dir.path().join("a.txt"), text).unwrap();
        let args = GrepArgs {
            regex: true,
            ..grep_args(query)
        };
        let found = run_grep(dir.path(), &args).unwrap().files.pop();
        found.map_or_else(Vec::new, |file| {
            file.matches.iter().map(|line| line.line_number).collect()
        })
    };
    let text = "one\nanother one\none more\n";
    assert_eq!(lines(text, "^one"), [1, 3]);
    assert_eq!(lines(text, "one$"), [1, 2]);
    assert_eq!(lines(text, r"\Aone\z"), [1]);
    assert_eq!(lines(text, "(?i-m)^ONE$"), [1]);
    assert_eq!(lines(text, "one\\s+one"), [0; 0]);
    assert_eq!(lines("one\r\ntwo\r\n", "^two$"), [2]);
    // Not before a newline, a carriage return is a character of its line.
    assert_eq!(lines("one\rtwo\n", "one.two"), [1]);
}

#[test]
fn ignore_files_count_until_they_are_switched_off() {
    let dir = tempdir().unwrap();
    for name in ["kept.txt", "left.txt", ".hidden.txt"] {
        fs::write(dir.path().join(name), "needle\n").unwrap();
    }
    fs::write(dir.path().join(".rgignore"), "left.txt\n").unwrap();
    let mut args = grep_args("needle");
    assert_eq!(paths(dir.path(), &args), ["kept.txt"]);
    args.no_ignore = true;
    assert_eq!(paths(dir.path(), &args), ["kept.txt", "left.txt"]);
    args.hidden = true;
    assert_eq!(paths(dir.path(), &args), [".hidden.txt", "kept.txt", "left.txt"]);
}

#[test]
fn one_file_is_searched_alone() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    for name in ["[id].tsx", "i.tsx", "sub/[id].tsx"] {
        fs::write(dir.path().join(name), "needle\n").unwrap();
    }
    fs::write(dir.path().join(".ignore"), "*.tsx\n").unwrap();
    let args = GrepArgs {
        file: Some(dir.path().join("[id].tsx")),
        ..grep_args("needle")
    };
    assert_eq!(paths(dir.path(), &args), ["[id].tsx"]);
}

#[test]
fn globs_follow_the_rules_of_ignore_files() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/sub")).unwrap();
    for name in ["main.rs", "notes.log", "src/main.rs", "src/lib.rs", "src/sub/deep.rs"] {
        fs::write(dir.path().join(name), "needle\n").unwrap();
    }
    let with = |glob: &str, file_type: Option<&str>| {
        let args = GrepArgs {
            glob: Some(glob.to_string()),
            file_type: file_type.map(str::to_string),
            ..grep_args("needle")
        };
        paths(dir.path(), &args)
    };
    assert_eq!(with("main.rs", None), ["main.rs", "src/main.rs"]);
    assert_eq!(with("/main.rs", None), ["main.rs"]);
    assert_eq!(with("src/*.rs", None), ["src/lib.rs", "src/main.rs"]);
    assert_eq!(with("!src/", None), ["main.rs", "notes.log"]);
    assert_eq!(with("!*.rs", None), ["notes.log"]);
    assert_eq!(with("*.log", Some("rs")), [""; 0]);
    // Not known to ignore files, and sent all the same.
    assert_eq!(with("./src/*.rs", None), ["src/lib.rs", "src/main.rs"]);
    assert_eq!(
        with(&format!("{}/src/*.rs", dir.path().display()), None),
        ["src/lib.rs", "src/main.rs"]
    );
    assert_eq!(with("lib.rs, *.log", None), ["notes.log", "src/lib.rs"]);
    assert_eq!(with("{lib,main}.rs", None), ["main.rs", "src/lib.rs", "src/main.rs"]);
    // Negated comma lists, leading commas, escaped commas, root-only `./`,
    // and trailing-slash search roots must all behave cleanly.
    assert_eq!(with("!*.log, !main.rs", None), ["src/lib.rs", "src/sub/deep.rs"]);
    assert_eq!(
        with(", !*.log", None),
        ["main.rs", "src/lib.rs", "src/main.rs", "src/sub/deep.rs"]
    );
    assert_eq!(
        with("./", None),
        ["main.rs", "notes.log", "src/lib.rs", "src/main.rs", "src/sub/deep.rs"]
    );
    assert_eq!(with(r"a\,b.rs", None), [""; 0]);
    let trailing_root = std::path::PathBuf::from(format!("{}/", dir.path().display()));
    let trailing_args = GrepArgs {
        query: "needle".to_string(),
        regex: false,
        file_type: None,
        paths_only: true,
        hidden: false,
        no_ignore: false,
        path: None,
        file: None,
        glob: Some(format!("{}/src/*.rs", dir.path().display())),
    };
    let trailing_paths: Vec<String> = run_grep(&trailing_root, &trailing_args)
        .unwrap()
        .files
        .into_iter()
        .map(|file| file.path)
        .collect();
    assert_eq!(trailing_paths, ["src/lib.rs", "src/main.rs"]);
    // Truncated `find` with `paths_only: true` stays pure paths without prose.
    let find_args = crate::args::FindArgs {
        query_parts: Vec::new(),
        file_type: None,
        paths_only: true,
        debug_score: false,
        max_files: 1,
        hidden: false,
        no_ignore: false,
        path: None,
        file: None,
        glob: Some("*.rs".to_string()),
    };
    let find_result = crate::find::run_find(dir.path(), &find_args).unwrap();
    assert!(find_result.total_files > 1);
    let paths_only_out = crate::render::render_find_output(&find_result, &find_args);
    assert_eq!(paths_only_out.lines().count(), 1, "{paths_only_out}");
    assert!(!paths_only_out.contains("omitted"), "{paths_only_out}");
    // What a glob asks for is searched even when an ignore file names it.
    fs::write(dir.path().join(".ignore"), "*.log\n").unwrap();
    assert_eq!(with("*.log", None), ["notes.log"]);
}

#[test]
fn a_file_that_matches_can_be_named_alone() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "needle\nneedle\n").unwrap();
    fs::write(dir.path().join("b.txt"), "nothing\n").unwrap();
    fs::write(dir.path().join("binary"), b"needle\n\0").unwrap();
    let args = GrepArgs {
        paths_only: true,
        ..grep_args("needle")
    };
    let result = run_grep(dir.path(), &args).unwrap();
    assert_eq!((result.total_files, result.files[0].path.as_str()), (1, "a.txt"));
}

/// More entries than one thread walks alone, with a match on either side of
/// where the others join in.
#[test]
fn a_large_tree_is_searched_once_and_whole() {
    let dir = tempdir().unwrap();
    for folder in 0..50 {
        let folder = dir.path().join(format!("d{folder:02}"));
        fs::create_dir(&folder).unwrap();
        for file in 0..100 {
            let text = if file % 50 == 7 { "needle\n" } else { "hay\n" };
            fs::write(folder.join(format!("f{file:02}.txt")), text).unwrap();
        }
    }
    let found = paths(dir.path(), &grep_args("needle"));
    let expected: Vec<String> = (0..50)
        .flat_map(|folder| [7, 57].map(|file| format!("d{folder:02}/f{file:02}.txt")))
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn letters_match_whole_and_in_pieces() {
    let dir = tempdir().unwrap();
    // 글 in pieces, as macOS saves the names and the lists it makes.
    let pieces = "\u{1100}\u{1173}\u{11af}";
    fs::write(
        dir.path().join(format!("{pieces}.txt")),
        format!("{pieces} in pieces\n글 whole\n"),
    )
    .unwrap();

    for regex in [false, true] {
        for query in ["글", pieces] {
            let mut args = grep_args(query);
            args.regex = regex;
            assert_eq!(run_grep(dir.path(), &args).unwrap().total_matches, 2, "{query} {regex}");
        }
    }
    let mut args = grep_args("whole");
    args.glob = Some("글.*".to_string());
    assert_eq!(run_grep(dir.path(), &args).unwrap().total_matches, 1);
}
