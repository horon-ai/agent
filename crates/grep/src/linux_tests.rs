//! Names that are not UTF-8, which only Linux filesystems take, and links.

use crate::args::{GrepArgs, OutlineArgs};
use crate::outline::run_outline;
use crate::search::run_grep;
use crate::workspace::{SearchScope, map_files, relative_raw_bytes};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::Path;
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

/// Context path keys are matched exactly against the displayed
/// (disambiguated) path. For non-UTF-8 colliders `a\xff.py` / `a\xfe.py`:
/// a context entry keyed by the disambiguated form (`a\u{FFFD}.py#b=ff`)
/// compresses only that collider, and an entry keyed by the bare lossy
/// form (`a\u{FFFD}.py`, e.g. from an older harness) matches neither
/// collider, degrading safely to full uncompressed output.
#[test]
fn outline_context_keys_on_disambiguated_path_for_non_utf8_names() {
    let dir = tempdir().unwrap();
    let body = (0..12)
        .map(|i| format!("def f{i}():\n    return {i}\n"))
        .collect::<String>();
    fs::write(dir.path().join(OsStr::from_bytes(b"a\xff.py")), &body).unwrap();
    fs::write(dir.path().join(OsStr::from_bytes(b"a\xfe.py")), &body).unwrap();

    let make_args = |file: &str, context: &std::path::Path| OutlineArgs {
        file: file.to_string(),
        max_items: None,
        path: None,
        context_json: Some(context.display().to_string()),
    };

    // Disambiguated key: applies to exactly that collider.
    let disamb_ctx = dir.path().join("ctx-disamb.json");
    fs::write(
        &disamb_ctx,
        r#"{"known_files":[{"path":"a\uFFFD.py#b=ff","structure_confidence":0.95,"current_version_confidence":0.9,"prune_confidence":0.85}]}"#,
    )
    .unwrap();
    let ff = run_outline(dir.path(), &make_args("a\u{FFFD}.py#b=ff", &disamb_ctx)).unwrap();
    assert!(
        ff.context_applied.is_some(),
        "disambiguated key must compress the matching collider"
    );
    let fe = run_outline(dir.path(), &make_args("a\u{FFFD}.py#b=fe", &disamb_ctx)).unwrap();
    assert!(
        fe.context_applied.is_none(),
        "familiarity must not bleed to the other collider"
    );
    assert_eq!(fe.structure.omitted_count, 0);

    // Bare lossy key (older harness): matches neither collider, so both
    // stay uncompressed instead of compressing the wrong file.
    let lossy_ctx = dir.path().join("ctx-lossy.json");
    fs::write(
        &lossy_ctx,
        r#"{"known_files":[{"path":"a\uFFFD.py","structure_confidence":0.95,"current_version_confidence":0.9,"prune_confidence":0.85}]}"#,
    )
    .unwrap();
    for file in ["a\u{FFFD}.py#b=ff", "a\u{FFFD}.py#b=fe"] {
        let result = run_outline(dir.path(), &make_args(file, &lossy_ctx)).unwrap();
        assert!(
            result.context_applied.is_none(),
            "bare lossy key must not match byte-collider {file}"
        );
        assert_eq!(result.structure.omitted_count, 0);
    }
}

#[test]
fn links_are_searched_and_broken_ones_skipped() {
    let outside = tempdir().unwrap();
    fs::create_dir(outside.path().join("dir")).unwrap();
    for name in ["target.txt", "dir/inner.txt"] {
        fs::write(outside.path().join(name), "needle\n").unwrap();
    }
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("regular.txt"), "needle\n").unwrap();
    symlink(outside.path().join("target.txt"), dir.path().join("linkfile.txt")).unwrap();
    symlink(outside.path().join("dir"), dir.path().join("linkdir")).unwrap();
    symlink(outside.path().join("missing"), dir.path().join("broken.txt")).unwrap();
    let args = grep_args("needle");
    assert_eq!(
        paths(dir.path(), &args),
        ["linkdir/inner.txt", "linkfile.txt", "regular.txt"]
    );

    let root = outside.path().join("root");
    symlink(dir.path(), &root).unwrap();
    assert_eq!(paths(&root, &args).len(), 3);
}

#[test]
fn names_that_are_not_utf8_stay_apart() {
    let dir = tempdir().unwrap();
    for name in [b"bad\xffname.txt".as_slice(), b"bad\xfename.txt"] {
        fs::write(dir.path().join(OsStr::from_bytes(name)), b"needle \xff\n").unwrap();
    }
    let result = run_grep(dir.path(), &grep_args("needle")).unwrap();
    assert_eq!((result.total_files, result.total_matches), (2, 2));
    assert_ne!(result.files[0].path, result.files[1].path);
}

#[test]
fn relative_raw_bytes_only_set_for_non_utf8_names() {
    let root = Path::new("/root");
    assert_eq!(relative_raw_bytes(root, Path::new("/root/a.txt")), None);
    let bad = Path::new("/root").join(OsStr::from_bytes(b"a\xff.txt"));
    assert_eq!(relative_raw_bytes(root, &bad).as_deref(), Some(b"a\xff.txt".as_slice()));
}

#[test]
fn files_are_sorted_by_the_bytes_of_their_paths() {
    let names: [&[u8]; 4] = [b"a\xff.rs", b"a\xfe.rs", b"zz.rs", b"aa.rs"];

    let make_corpus = |order: &[&[u8]]| {
        let dir = tempdir().unwrap();
        for name in order {
            fs::write(dir.path().join(OsStr::from_bytes(name)), "fn x() {}\n").unwrap();
        }
        dir
    };

    let forward = make_corpus(&names);
    let reversed_names: Vec<&[u8]> = names.iter().rev().copied().collect();
    let backward = make_corpus(&reversed_names);

    let display = |root: &Path| {
        let scope = SearchScope {
            root,
            file: None,
            file_type: None,
            glob: None,
            hidden: false,
            no_ignore: true,
            allow_path: None,
        };
        map_files(&scope, |file| Some(file.display_path())).unwrap()
    };

    // Native byte order: 'a'(0x61) < 0xfe < 0xff, so "aa.rs" sorts before
    // both collider names.
    let expected = vec![
        "aa.rs".to_string(),
        "a\u{FFFD}.rs#b=fe".to_string(),
        "a\u{FFFD}.rs#b=ff".to_string(),
        "zz.rs".to_string(),
    ];
    assert_eq!(display(forward.path()), expected);
    assert_eq!(
        display(backward.path()),
        expected,
        "entry order must not depend on filesystem creation/readdir order"
    );
}

#[test]
fn glob_and_type_filters_match_raw_bytes_not_lossy_display() {
    let dir = tempdir().unwrap();
    for name in [
        b"a\xff.txt".as_slice(),
        b"a\xfe.txt",
        b"c\xff.rs",
        b"plain.txt",
        b"plain.rs",
    ] {
        fs::write(dir.path().join(OsStr::from_bytes(name)), "x\n").unwrap();
    }

    let collect = |glob: Option<&str>, file_type: Option<&str>| {
        let scope = SearchScope {
            root: dir.path(),
            file: None,
            file_type,
            glob,
            hidden: false,
            no_ignore: true,
            allow_path: None,
        };
        map_files(&scope, |file| Some(file.display_path())).unwrap()
    };

    // Extension globs and types include non-UTF-8 names: they match the
    // raw bytes.
    assert_eq!(
        collect(Some("*.txt"), None),
        vec![
            "a\u{FFFD}.txt#b=fe".to_string(),
            "a\u{FFFD}.txt#b=ff".to_string(),
            "plain.txt".to_string(),
        ]
    );
    assert_eq!(
        collect(None, Some("rs")),
        vec!["c\u{FFFD}.rs#b=ff".to_string(), "plain.rs".to_string()]
    );
    // `?` matches a single byte-run on raw paths (rg semantics), so it
    // matches the single invalid byte; a literal U+FFFD glob must NOT
    // match because the raw name contains 0xff, not the replacement char.
    assert_eq!(
        collect(Some("a?.txt"), None),
        vec!["a\u{FFFD}.txt#b=fe".to_string(), "a\u{FFFD}.txt#b=ff".to_string(),]
    );
    assert_eq!(collect(Some("a\u{FFFD}.txt"), None), Vec::<String>::new());
    // The '#b=' display suffix is display-only and must never leak into
    // glob matching.
    assert_eq!(collect(Some("*ff"), None), Vec::<String>::new());
    assert_eq!(collect(Some("*#b=*"), None), Vec::<String>::new());
}
