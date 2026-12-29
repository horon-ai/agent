//! `~/…`, `file://…` and names stored in pieces in a tool's path arguments.

use super::path_policy::{PATCH_PATH_HEADERS, path_keys, read_target_path_text};
use serde_json::Value;
use std::path::Path;

/// Put the real path where a call names one by `~/…`, by `file://…`, or with
/// whole letters where the disk stores them in pieces.
///
/// The registry does this before the approval gates read the input, so what
/// they judge is the path the tool opens. A folder that is really called `~`
/// is reachable as `./~`.
pub(crate) fn settle_paths(tool: &str, input: &mut Value, working_dir: Option<&Path>) {
    let home = horon_agent_platform::paths::home_dir();
    let settle = |path: &mut String| {
        if let Some(home) = &home {
            expand_home_path(path, home);
        }
        let name = if tool == "read" {
            read_target_path_text(path)
        } else {
            path.as_str()
        };
        let base = working_dir.unwrap_or(Path::new(""));
        if let Some(stored) = horon_agent_core::names::as_stored(base, name) {
            path.replace_range(..name.len(), &stored);
        }
    };
    let Some(object) = input.as_object_mut() else {
        return;
    };
    let lists: &[&str] = match tool {
        "ast_grep" | "ast_edit" => &["path", "paths"],
        "generate_image" => &["input"],
        "debug" => &["breakpoints", "remove"],
        "bash" => &["cwd"],
        _ => &[],
    };
    for key in path_keys(tool).iter().chain(lists) {
        match object.get_mut(*key) {
            Some(Value::String(path)) => settle(path),
            Some(Value::Array(items)) => {
                for item in items {
                    if let Value::String(path) = item {
                        settle(path);
                    }
                }
            }
            _ => {}
        }
    }
    if tool == "apply_patch"
        && let Some(Value::String(patch)) = object.get_mut("patch_text")
        && (patch.contains(": ~") || !patch.is_ascii())
    {
        let mut lines: Vec<String> = patch.split('\n').map(str::to_owned).collect();
        for line in &mut lines {
            for header in PATCH_PATH_HEADERS {
                if let Some(path) = line.strip_prefix(header) {
                    let mut path = path.to_owned();
                    settle(&mut path);
                    *line = format!("{header}{path}");
                    break;
                }
            }
        }
        *patch = lines.join("\n");
    }
}

fn expand_home_path(path: &mut String, home: &Path) {
    let expanded = if let Some(rest) = path.strip_prefix('~') {
        let Some(rest) = rest
            .strip_prefix(['/', std::path::MAIN_SEPARATOR])
            .or_else(|| rest.is_empty().then_some(""))
        else {
            return;
        };
        if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        }
    } else if path
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
        && let Ok(url) = url::Url::parse(path)
        && let Ok(target) = url.to_file_path()
    {
        target
    } else {
        return;
    };
    if let Some(text) = expanded.to_str() {
        *path = text.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// macOS finds either spelling by itself, so only the part a test can see
    /// everywhere is asserted there.
    #[test]
    fn a_name_the_disk_stores_in_pieces_is_the_one_the_tool_opens() {
        let stored = "\u{1100}\u{1173}\u{11af}.txt";
        let folder = tempfile::tempdir().expect("a folder");
        std::fs::write(folder.path().join(stored), "x").expect("a file");
        if folder.path().join("글.txt").exists() {
            return;
        }
        let settled = |tool: &str, mut input: Value| {
            settle_paths(tool, &mut input, Some(folder.path()));
            input
        };
        assert_eq!(settled("write", json!({"file_path": "글.txt"}))["file_path"], stored);
        assert_eq!(
            settled("read", json!({"file_path": "글.txt:3-5"}))["file_path"],
            format!("{stored}:3-5")
        );
        assert_eq!(settled("write", json!({"file_path": "들.txt"}))["file_path"], "들.txt");
        let patch = "*** Begin Patch\n*** Update File: 글.txt\n@@\n-글.txt\n+b\n*** End Patch";
        assert_eq!(
            settled("apply_patch", json!({"patch_text": patch}))["patch_text"],
            patch.replacen("글.txt", stored, 1)
        );
    }

    #[test]
    fn a_home_path_is_the_home_directory_before_anyone_judges_it() {
        let home = horon_agent_platform::paths::home_dir().expect("home");
        let at_home = |rest: &str| home.join(rest).to_string_lossy().into_owned();
        let expanded = |tool: &str, mut input: Value| {
            settle_paths(tool, &mut input, None);
            input
        };

        let read = expanded("read", json!({"file_path": "~/notes.md:3-5"}));
        assert_eq!(read["file_path"], at_home("notes.md:3-5"));
        assert_eq!(expanded("ls", json!({"path": "~"}))["path"], *home.to_string_lossy());
        assert_eq!(
            expanded("ast_edit", json!({"paths": ["~/a.rs", "b.rs"]}))["paths"],
            json!([at_home("a.rs"), "b.rs"])
        );
        assert_eq!(expanded("ast_edit", json!({"path": "~/a.rs"}))["path"], at_home("a.rs"));
        let patch = "*** Begin Patch\n*** Update File: ~/a.txt\n@@\n-*** Add File: ~/x\n+b\n*** End Patch";
        assert_eq!(
            expanded("apply_patch", json!({"patch_text": patch}))["patch_text"],
            patch.replacen("~/a.txt", &at_home("a.txt"), 1)
        );
        for literal in ["./~", "~someone/x", "a~", "notes.md"] {
            assert_eq!(expanded("write", json!({"file_path": literal}))["file_path"], literal);
        }
    }
}
