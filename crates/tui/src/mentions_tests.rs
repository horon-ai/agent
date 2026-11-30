use super::*;

fn token(before: &str) -> Option<Token> {
    token_at(before, 0, true)
}

#[test]
fn a_token_opens_after_a_space_or_a_line_start() {
    let path = token("look at @src/ma").expect("an @ mention");
    assert_eq!(
        (
            path.kind,
            path.root,
            path.quoted,
            path.start,
            path.end,
            path.query.as_str()
        ),
        (Kind::Path, Root::Workspace, false, 8, 15, "src/ma")
    );
    let home = token("see ~/dev/ho").expect("a ~/ mention");
    assert_eq!((home.root, home.start, home.query.as_str()), (Root::Home, 4, "dev/ho"));
    let quoted = token("see @\"my dir/fi").expect("a quoted mention");
    assert_eq!(
        (quoted.quoted, quoted.start, quoted.query.as_str()),
        (true, 4, "my dir/fi")
    );
    let skill = token("do /skill:re").expect("a skill address");
    assert_eq!(
        (skill.kind, skill.start, skill.query.as_str()),
        (Kind::Skill, 3, "skill:re")
    );

    assert_eq!(token("mail me@host"), None, "an address inside a word");
    assert_eq!(token("@\"a b\" done"), None, "a closed quote ends the mention");
    assert_eq!(token("see /skills"), None, "only a skill address opens inline");
    // A window cut from the middle of a line does not start a token.
    assert_eq!(token_at("@abc", 10, false), None);
}

#[test]
fn a_folder_keeps_the_caret_inside_and_a_file_closes_the_token() {
    let at = token("@").expect("an @ mention");
    assert_eq!(render(&at, "src/"), ("@src/".to_string(), 0));
    assert_eq!(render(&at, "src/main.rs"), ("@src/main.rs ".to_string(), 0));
    assert_eq!(render(&at, "my dir/"), ("@\"my dir/\"".to_string(), 1));
    let home = token("~/").expect("a ~/ mention");
    assert_eq!(render(&home, "dev/a b.txt"), ("\"~/dev/a b.txt\" ".to_string(), 0));
}

#[test]
fn a_path_token_lists_its_folder_or_searches_the_workspace() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let root = workspace.path();
    for (path, body) in [
        ("src/main.rs", ""),
        ("src/lib.rs", ""),
        ("docs/guide.md", ""),
        ("target/out.bin", ""),
        (".gitignore", "target/\n"),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        std::fs::write(path, body).expect("a file");
    }
    let index = Index::build(root);
    let names = |before: &str| -> Vec<String> {
        let token = token(before).expect("a mention");
        path_matches(&token, root, Some(&index))
            .into_iter()
            .map(|entry| entry.name)
            .collect()
    };

    // A bare `@` lists the workspace, folders first and hidden names left out.
    assert_eq!(names("@"), ["docs/", "src/", "target/"]);
    assert_eq!(names("@src/"), ["src/lib.rs", "src/main.rs"]);
    assert_eq!(names("@."), [".gitignore"], "a leading dot asks for hidden names");
    // A bare word searches every folder, by file name first.
    assert_eq!(names("@mai").first().map(String::as_str), Some("src/main.rs"));
    assert!(names("@out").is_empty(), "the search showed an ignored file");
    // A listing never leaves the workspace.
    assert!(names("@../").is_empty());
    assert!(names("@src/../../").is_empty());
}
