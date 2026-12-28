//! What each key does to a draft. `|` marks the caret, `⎋` is `esc` and `®` is
//! `ctrl+r`.

use std::sync::mpsc;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;

use super::*;
use crate::app::{Action, App};
use crate::sdk_bridge::Incoming;

fn event(key: char) -> KeyEvent {
    match key {
        '⎋' => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        '®' => KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        '⏎' => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        key => KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE),
    }
}

/// The draft of `marked` in normal mode.
fn normal(marked: &str) -> (Vim, Input) {
    let mut input = Input::new();
    input.set_text(&marked.replace('|', ""));
    input.move_to(marked.chars().position(|c| c == '|').expect("a caret"));
    let vim = Vim {
        enabled: true,
        mode: Mode::Normal,
        ..Vim::default()
    };
    (vim, input)
}

fn marked(input: &Input) -> String {
    let mut text = input.chars().to_vec();
    text.insert(input.cursor(), '|');
    text.into_iter().collect()
}

/// Press each key as the client does: one that Vim passes on is typed.
fn press(vim: &mut Vim, input: &mut Input, keys: &str) {
    for key in keys.chars() {
        if vim.on_key(event(key), input) == Reply::Passed && vim.mode == Mode::Insert {
            input.insert(key);
        }
    }
}

fn check(cases: &[(&str, &str, &str)]) {
    for (before, keys, after) in cases {
        let (mut vim, mut input) = normal(before);
        press(&mut vim, &mut input, keys);
        assert_eq!(marked(&input), *after, "{keys:?} on {before:?}");
    }
}

#[test]
fn motions_stop_where_vim_stops() {
    check(&[
        ("|one two", "w", "one |two"),
        ("|one two", "ww", "one tw|o"),
        ("|one two", "e", "on|e two"),
        ("one two |three", "2b", "|one two three"),
        ("|foo.bar baz", "w", "foo|.bar baz"),
        ("|foo.bar baz", "W", "foo.bar |baz"),
        // A Latin word ends where Hangul begins.
        ("|한글abc", "w", "한글|abc"),
        // `j` keeps aiming for the column it left.
        ("a|bc\nd\nxyz", "jj", "abc\nd\nx|yz"),
        ("|abc\ndefg", "$j", "abc\ndef|g"),
        ("ab|c\n\n  de", "G", "abc\n\n  |de"),
        ("abc\n  d|e", "gg", "|abc\n  de"),
        ("a\nb\n|c", "2G", "a\n|b\nc"),
        ("|a b\n\nc", "}", "a b\n|\nc"),
        ("  a|b", "0", "|  ab"),
        ("  a|b", "^", "  |ab"),
        ("f(a, |b) x", "%", "f|(a, b) x"),
        ("|a.b.c", "f.;", "a.b|.c"),
        ("|a.b.c", "f.;,", "a|.b.c"),
        ("|a.b.c", "t.;", "a.|b.c"),
        ("|abc", "fz", "|abc"),
        // One character on screen is one step, however many it is made of.
        ("|👩\u{200d}💻 a", "w", "👩\u{200d}💻 |a"),
        ("|#\u{fe0f}\u{20e3}a", "w", "#\u{fe0f}\u{20e3}|a"),
    ]);
}

#[test]
fn operators_take_what_the_motion_covers() {
    check(&[
        ("one |two three", "dw", "one |three"),
        ("one two |three", "dw", "one two| "),
        // The last word of a line does not take the line break.
        ("|one\ntwo", "dw", "|\ntwo"),
        ("a |b c d", "2dw", "a |d"),
        ("a |b c d", "d2w", "a |d"),
        ("|one two", "cwx⎋", "|x two"),
        ("one t|wo", "D", "one |t"),
        ("a|b\ncd\nef", "dj", "|ef"),
        ("ab\nc|d", "dk", "|"),
        ("ab\nc|d", "dd", "|ab"),
        ("|ab\ncd\nef", "2dd", "|ef"),
        ("a|b", "ccx⎋", "|x"),
        ("|abc", "xx", "|c"),
        ("ab|c", "X", "a|c"),
        // An accent goes with its letter.
        ("|e\u{301}x", "x", "|x"),
        ("|#\u{fe0f}\u{20e3}a", "dw", "|a"),
        ("|e\u{301}x", "vlrz", "|zz"),
        ("|abc", "3rx", "xx|x"),
        ("|abc", "4rx", "|abc"),
        ("|aBß", "3~", "Ab|ß"),
        ("|one\n  two\n)x", "3J", "one two|)x"),
        ("|a\n\nb", "3>>", "    |a\n\n    b"),
        ("    |a", "<<", "|a"),
        // A key that means nothing ends the command and does nothing.
        ("|abc", "gzx", "|bc"),
        ("|abc", "d⎋x", "|bc"),
    ]);
}

#[test]
fn text_objects_find_their_ends() {
    check(&[
        ("say |\"a b\" now", "ci\"x⎋", "say \"|x\" now"),
        ("|say \"a b\" now", "di\"", "say \"|\" now"),
        ("f(a, |b)", "da(", "|f"),
        ("f(g(x), |b)", "dib", "f(|)"),
        ("one |two three", "daw", "one |three"),
        ("one two |three", "daw", "one tw|o"),
        ("one t|wo three", "diw", "one | three"),
        ("|no brackets", "di(", "|no brackets"),
        ("|call a(b) c", "di(", "call a(|) c"),
        ("say |\"a b\"", "da\"", "sa|y"),
    ]);
}

#[test]
fn a_count_takes_as_many_text_objects() {
    check(&[
        ("|one two three", "2daw", "|three"),
        ("|one two three", "d2iw", "|two three"),
        ("|one two three", "c3iwx⎋", "|x three"),
        ("one |two three", "2daw", "on|e"),
        ("f(g(|x), b)", "d2i(", "f(|)"),
        ("|a b c d", "daw2.", "|d"),
    ]);
}

#[test]
fn an_object_typed_again_makes_the_selection_larger() {
    check(&[
        ("|one two three", "vawawd", "|three"),
        ("|one two three", "viwiwiwd", "| three"),
        ("f(g(|xy), b)", "vi(i(d", "f(|)"),
        ("f(g(|xy), b)", "va(a(d", "|f"),
    ]);
}

#[test]
fn a_block_on_lines_of_its_own_keeps_its_bracket_lines() {
    check(&[
        ("fn a() {\n    |x\n    y\n}\nz", "ci{b⎋", "fn a() {\n|b\n}\nz"),
        ("fn a() {\n    |x\n  }", "di{", "fn a() {\n  |}"),
        ("fn a() {\n    |x\n}", "vi{d", "fn a() {\n|}"),
        ("[\n|1,\n]", "yi[jp", "[\n1,\n]\n|1,"),
        ("{ |x }", "ci{y⎋", "{|y}"),
    ]);
}

#[test]
fn a_selection_is_shifted_and_joined_by_the_lines_it_touches() {
    check(&[
        ("a\n|\nb", "v>", "a\n|\nb"),
        ("|a\n\nb", "vjJ", "|a\nb"),
        ("a|b", "vJ", "a|b"),
    ]);
}

#[test]
fn a_selection_is_cut_copied_and_replaced() {
    check(&[
        ("a|bcd", "vld", "a|d"),
        ("abc|d", "vhhd", "|a"),
        ("a|b\ncd\nef", "Vjd", "|ef"),
        ("a|b\ncd", "vjy", "a|b\ncd"),
        ("|one two", "vey$p", "one twoon|e"),
        ("|one two", "yiwwviwp", "one on|e"),
        ("|a bc", "vU", "|A bc"),
        ("|ab\ncd", "VjJ", "ab| cd"),
        ("one |two", "viwcx⎋", "one |x"),
    ]);
}

#[test]
fn copied_lines_and_words_are_put_back() {
    check(&[
        ("ab\n|cd\nef", "ddp", "ab\nef\n|cd"),
        ("|ab\ncd", "yyP", "|ab\nab\ncd"),
        ("|ab", "yy2p", "ab\n|ab\nab"),
        ("|ab cd", "yw$p", "ab cdab| "),
        // Deleting nothing leaves the copy alone.
        ("|ab\n\ncd", "yiwjxkP", "a|bab\n\ncd"),
        ("|a\nb", "yyjVp", "a\n|a"),
    ]);
}

#[test]
fn undo_takes_back_one_command_or_one_stay_in_insert_mode() {
    check(&[
        ("|one two three", "dwdwuu", "|one two three"),
        ("|one two three", "dwdwuu®", "|two three"),
        ("|b", "ixy⎋u", "|b"),
        ("|a b", "cwxy⎋u", "|a b"),
        ("|a", "oxy⎋u", "|a"),
        ("|a", "u", "|a"),
        ("|ab", "Ac⎋u", "a|b"),
    ]);
}

#[test]
fn a_dot_repeats_the_last_change() {
    check(&[
        ("|one two three", "dw.", "|three"),
        ("|a b c d", "dw2.", "|d"),
        ("|a b", "cwx⎋w.", "x |x"),
        ("|ab", "Ax⎋.", "abx|x"),
        ("|abcdef", "vld.", "|ef"),
        ("|a\nb\nc\nd", "Vjd.", "|"),
        ("|a", ".", "|a"),
    ]);
}

/// A chip stands for one file, so the draft never holds it twice.
#[test]
fn an_attachment_moves_and_is_never_doubled() {
    let chip = crate::anchor::char_for(crate::anchor::Kind::Image, 1).expect("an anchor");
    let case = |before: &str, keys: &str, after: &str| {
        let (before, after) = (
            before.replace('@', &chip.to_string()),
            after.replace('@', &chip.to_string()),
        );
        check(&[(before.as_str(), keys, after.as_str())]);
    };
    case("|@ b", "yyp", "@ b\n |b");
    case("|@ b", "dlp", " |@b");
    case("|@b", "x", "|b");
}

#[test]
fn keys_vim_does_not_know_stay_the_clients() {
    let control_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);
    let (mut vim, mut input) = normal("|ab");
    for key in [
        event('⏎'),
        event('⎋'),
        control_l,
        KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
    ] {
        assert_eq!(vim.on_key(key, &mut input), Reply::Passed, "{key:?}");
    }
    // `enter` ends a half-typed command instead of sending the draft.
    press(&mut vim, &mut input, "d");
    assert_eq!(vim.label().as_deref(), Some("NORMAL d"));
    assert_eq!(vim.on_key(event('⏎'), &mut input), Reply::Taken);
    assert_eq!(vim.label().as_deref(), Some("NORMAL"));

    let mut off = Vim::default();
    assert_eq!(off.on_key(event('x'), &mut input), Reply::Passed);
    assert_eq!((off.label(), off.block_caret()), (None, None));
}

/// Whatever is typed, the caret stands on a character, a chip stays single, and
/// `u` finds the way back to the first draft.
#[test]
fn any_keys_keep_the_draft_whole_and_undoable() {
    const KEYS: &[char] = &[
        'h', 'j', 'k', 'l', 'w', 'W', 'b', 'B', 'e', 'E', '0', '^', '$', 'G', 'g', '{', '}', '%', ';', ',', 'f', 'T',
        't', 'F', 'd', 'c', 'y', '<', '>', 'x', 'X', 'D', 'C', 's', 'S', 'Y', 'r', 'p', 'P', 'J', '~', 'u', '.', 'i',
        'a', 'I', 'A', 'o', 'O', 'v', 'V', 'U', 'R', '(', '"', '2', '3', '⎋', '⎋', '®', '한', ' ',
    ];
    let chip = crate::anchor::char_for(crate::anchor::Kind::Text, 7).expect("an anchor");
    let first = format!("fn a(b, \"c d\") {{\n\n  한글 e\u{301}f {chip} 👩\u{200d}💻 g\n}}\n");
    let mut seed = 7u64;
    let mut next = |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(seed >> 33).expect("31 bits") % below
    };
    for _ in 0..400 {
        let (mut vim, mut input) = normal(&format!("|{first}"));
        input.move_to(next(first.chars().count()));
        let mut typed = String::new();
        for _ in 0..60 {
            let key = KEYS[next(KEYS.len())];
            typed.push(key);
            press(&mut vim, &mut input, &key.to_string());
            let caret = input.cursor();
            assert!(caret <= input.char_count(), "{typed:?}");
            assert_eq!(input.cluster_start(caret), caret, "{typed:?}");
            let text = input.chars();
            assert!(text.iter().filter(|c| **c == chip).count() <= 1, "{typed:?}");
            if vim.mode != Mode::Insert {
                let empty = line_start(text, caret) == line_end(text, caret);
                // A selection may hold the break after its last line.
                let on_break = vim.mode == Mode::Visual && caret < text.len();
                assert!(empty || on_break || caret < line_end(text, caret), "{typed:?}");
            }
            if let Some((from, to)) = vim.selection(&input) {
                assert!(from <= caret && to >= caret, "{typed:?}");
            }
        }
        press(&mut vim, &mut input, "⎋⎋");
        press(&mut vim, &mut input, &"u".repeat(UNDO_KEPT));
        assert_eq!(input.text(), first, "{typed:?}");
    }
}

fn app() -> App {
    let (_sender, receiver) = mpsc::channel::<Incoming>();
    let mut app = App::new("socket".to_string(), receiver);
    app.vim.set_enabled(true);
    app
}

fn type_in(app: &mut App, keys: &str) -> Vec<Action> {
    keys.chars().filter_map(|key| app.on_key(event(key))).collect()
}

#[test]
fn esc_leaves_insert_mode_before_it_stops_the_turn() {
    let mut app = app();
    app.pending_turn = true;
    assert!(type_in(&mut app, "hi⎋").is_empty());
    assert_eq!(app.vim.label().as_deref(), Some("NORMAL"));
    assert!(type_in(&mut app, "v⎋").is_empty());
    assert_eq!(type_in(&mut app, "⎋"), [Action::Cancel]);
}

#[test]
fn a_draft_is_sent_from_normal_mode_and_recalled_with_k() {
    let mut app = app();
    assert_eq!(type_in(&mut app, "hi⎋⏎"), [Action::Send("hi".to_string())]);
    assert_eq!(app.vim.label().as_deref(), Some("INSERT"));
    type_in(&mut app, "⎋k");
    assert_eq!(marked(&app.input), "h|i");
    type_in(&mut app, "j");
    assert_eq!(marked(&app.input), "|");
}

#[test]
fn a_paste_in_normal_mode_is_undone_like_a_command() {
    let mut app = app();
    type_in(&mut app, "ab⎋");
    app.on_paste("xy");
    assert_eq!(marked(&app.input), "axy|b");
    type_in(&mut app, "u");
    assert_eq!(marked(&app.input), "a|b");
}

#[test]
fn the_frame_names_the_mode_and_marks_the_selection() {
    let mut app = app();
    type_in(&mut app, "abc⎋vh");
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let buffer = terminal.backend().buffer();
    let row = |y: u16| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
    let draft = (0..24).find(|y| row(*y).starts_with("│ ❯ abc")).expect("the draft");
    let reversed: Vec<u16> = (0..80)
        .filter(|x| buffer[(*x, draft)].modifier.contains(Modifier::REVERSED))
        .collect();
    assert_eq!(reversed, [5, 6]);
    assert!((0..24).any(|y| row(y).contains("VISUAL")), "no row names the mode");
}
