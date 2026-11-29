use super::*;

/// Each non-blank span as `(text, kind)`, the kind named by the colour.
fn kinds(text: &str, command: bool) -> (Vec<(String, &'static str)>, bool) {
    let theme = Theme::default();
    let (spans, next) = line(text, command, &theme);
    let named = spans
        .into_iter()
        .filter(|span| !span.content.trim().is_empty())
        .map(|span| {
            let kind = match span.style.fg {
                Some(color) if color == theme.core.accent => "program",
                Some(color) if color == theme.core.warning => "option",
                Some(color) if color == theme.core.success => "string",
                Some(color) if color == theme.core.muted => "quiet",
                _ => "plain",
            };
            (span.content.into_owned(), kind)
        })
        .collect();
    (named, next)
}

fn pairs(list: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
    list.iter().map(|(text, kind)| ((*text).to_string(), *kind)).collect()
}

#[test]
fn programs_options_strings_and_operators_take_their_own_colours() {
    let (spans, next) = kinds("FOO=1 gh run list --limit 5 \"a b\" 2>&1 | head -20 # tail", true);
    assert_eq!(
        spans,
        pairs(&[
            ("FOO=1", "quiet"),
            ("gh", "program"),
            ("run", "plain"),
            ("list", "plain"),
            ("--limit", "option"),
            ("5", "option"),
            ("\"a b\"", "string"),
            ("2", "option"),
            (">&", "quiet"),
            ("1", "option"),
            ("|", "quiet"),
            ("head", "program"),
            ("-20", "option"),
            ("# tail", "quiet"),
        ])
    );
    assert!(next, "the next line starts a new command");
}

#[test]
fn a_continued_line_does_not_start_a_command() {
    let (_, next) = kinds("cargo test \\", true);
    assert!(!next);
    let (spans, _) = kinds("  --locked 'open", false);
    assert_eq!(spans, pairs(&[("--locked", "option"), ("'open", "string")]));
}
