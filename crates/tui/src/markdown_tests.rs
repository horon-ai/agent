use super::*;
use crate::theme::SymbolPreset;
use crate::theme::depth::{self, ColorDepth};

fn rows_of(text: &str, width: u16, preset: SymbolPreset, color: ColorDepth, streaming: bool) -> Vec<Line<'static>> {
    let theme = depth::adapt(&Theme::default(), color);
    let options = Options {
        streaming,
        ..Options::default()
    };
    wrap::wrap_rows(render(text, &theme, preset.symbols(), width, options), width)
}

fn unicode(text: &str, width: u16) -> Vec<Line<'static>> {
    rows_of(text, width, SymbolPreset::Unicode, ColorDepth::TrueColor, false)
}

fn plain(line: &Line<'_>) -> String {
    line.spans.iter().map(|span| span.content.as_ref()).collect()
}

fn span_with<'a>(line: &'a Line<'static>, content: &str) -> &'a Span<'static> {
    line.spans
        .iter()
        .find(|span| span.content.trim() == content)
        .unwrap_or_else(|| panic!("no span {content:?} in {:?}", plain(line)))
}

#[test]
fn text_split_where_the_lines_settle_draws_the_same_as_the_text_whole() {
    let sample = "# Title\r\n\r\nwords with `code`\n- one\n- two\n\n| a | b |\n| - | - |\n| 1 | 2 |\nafter the table\n\n\
        ```rust\nfn main() {\n\n}\n```\n```diagram\nA --> B\n```\n```chart\nbar\n```\n> quote\n---\n한글 문장\n\
        1. item\n   under it\n   - nested\n     under that\n\n     and on\n2. next\n\
        > | a | b |\n> |---|---|\n> | 1 | 2 |\n> after\n> a | b\ntail";
    let theme = Theme::default();
    let symbols = SymbolPreset::Unicode.symbols();
    let options = Options {
        streaming: true,
        ..Options::default()
    };
    let mut settled_somewhere = false;
    for end in (0..=sample.len()).filter(|end| sample.is_char_boundary(*end)) {
        let text = &sample[..end];
        let whole = render_settling(text, &theme, symbols, 40, options);
        let (head, tail) = text.split_at(whole.settled_bytes);
        let mut halves = render(head, &theme, symbols, 40, options);
        assert_eq!(halves.len(), whole.settled_lines, "after {text:?}");
        halves.extend(render(tail, &theme, symbols, 40, options));
        assert_eq!(halves, whole.lines, "after {text:?}");
        assert_eq!(
            whole.lines,
            render(text, &theme, symbols, 40, options),
            "after {text:?}"
        );
        assert!(head.is_empty() || head.ends_with('\n'), "after {text:?}");
        settled_somewhere |= whole.settled_bytes > 0;
    }
    assert!(settled_somewhere);
}

#[test]
fn a_code_block_has_a_language_row_a_rail_on_every_row_and_coloured_keywords() {
    let theme = Theme::default();
    let rows = unicode("```rust\nfn main() {}\n```\n", 40);
    assert_eq!(rows.len(), 2, "{:?}", rows.iter().map(plain).collect::<Vec<_>>());
    assert_eq!(plain(&rows[0]).trim_end(), "▏ rust");
    assert!(plain(&rows[1]).starts_with("▏ fn main() {}"), "{:?}", plain(&rows[1]));
    for row in &rows {
        assert_eq!(wrap::drawn_width(&plain(row)), 40);
        let rail = &row.spans[0];
        assert_eq!(rail.content, "▏");
        assert_eq!(rail.style.fg, Some(theme.surface.dim));
        assert!(
            row.spans
                .iter()
                .all(|span| span.style.bg == Some(theme.surface.surface_raised)),
            "every cell of the row sits on the raised face"
        );
    }
    assert_eq!(span_with(&rows[0], "rust").style.fg, Some(theme.core.muted));
    assert_eq!(span_with(&rows[1], "fn").style.fg, Some(theme.surface.syntax_keyword));
}

#[test]
fn a_code_block_without_backgrounds_keeps_its_rail_and_drops_the_face() {
    let rows = rows_of(
        "```rust\nlet x = 1;\n```\n",
        30,
        SymbolPreset::Unicode,
        ColorDepth::None,
        false,
    );
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(plain(row).starts_with('▏'));
        assert!(
            row.spans
                .iter()
                .all(|span| span.style.bg.is_none() || span.style.bg == Some(Color::Reset))
        );
    }
}

#[test]
fn a_fence_that_has_not_closed_yet_draws_what_has_arrived_as_code() {
    let rows = rows_of(
        "```rust\nlet x = 1;\nlet y",
        30,
        SymbolPreset::Unicode,
        ColorDepth::TrueColor,
        true,
    );
    let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
    assert_eq!(text, vec!["▏ rust", "▏ let x = 1;", "▏ let y"]);

    // An opening line that is still being typed has no language row yet.
    let opening = rows_of("```ru", 30, SymbolPreset::Unicode, ColorDepth::TrueColor, true);
    assert!(
        opening.is_empty(),
        "{:?}",
        opening.iter().map(plain).collect::<Vec<_>>()
    );
}

#[test]
fn a_long_code_line_wraps_and_every_row_keeps_the_rail() {
    let rows = unicode("```\naaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n```\n", 16);
    assert!(rows.len() >= 3, "{:?}", rows.iter().map(plain).collect::<Vec<_>>());
    for row in &rows {
        assert!(plain(row).starts_with("▏ "), "{:?}", plain(row));
        assert_eq!(wrap::drawn_width(&plain(row)), 16);
    }
}

#[test]
fn the_ascii_preset_draws_a_code_block_and_a_list_with_ascii_only() {
    let source = "# T\n\n- a\n- [ ] b\n- [x] c\n\n> q\n\n```rust\nfn x() {}\n```\n\n---\n";
    let rows = rows_of(source, 30, SymbolPreset::Ascii, ColorDepth::None, false);
    for row in &rows {
        assert!(plain(row).is_ascii(), "{:?}", plain(row));
    }
    let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
    assert!(text.contains(&"* a".to_string()), "{text:?}");
    assert!(text.contains(&"[ ] b".to_string()), "{text:?}");
    assert!(text.contains(&"[x] c".to_string()), "{text:?}");
    assert!(text.contains(&"| q".to_string()), "{text:?}");
    assert!(text.contains(&"| rust".to_string()), "{text:?}");
}

#[test]
fn a_first_level_heading_gets_a_rule_and_the_others_do_not() {
    let theme = Theme::default();
    let rows = unicode("# Title\n## Sub\n### Third\n", 20);
    let text: Vec<String> = rows.iter().map(plain).collect();
    assert_eq!(text[0].trim_end(), "Title");
    assert_eq!(text[1], "─".repeat(20));
    assert_eq!(text[2].trim_end(), "Sub");
    assert_eq!(text[3].trim_end(), "Third");
    assert_eq!(text.len(), 4);
    assert_eq!(rows[1].spans[0].style.fg, Some(theme.surface.dim));
    let h1 = span_with(&rows[0], "Title").style;
    assert_eq!(h1.fg, Some(theme.surface.heading));
    assert!(h1.add_modifier.contains(Modifier::BOLD));
    assert_eq!(span_with(&rows[2], "Sub").style.fg, Some(theme.surface.heading));
    let h3 = span_with(&rows[3], "Third").style;
    assert_eq!(h3.fg, Some(theme.core.text));
    assert!(h3.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn bullets_numbers_and_tasks_are_drawn_with_the_preset_glyphs_and_roles() {
    let theme = Theme::default();
    let rows = unicode("- one\n1. two\n- [ ] three\n- [x] four\n", 30);
    let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
    assert_eq!(text, vec!["• one", "1. two", "☐ three", "☑ four"]);
    assert_eq!(rows[0].spans[0].style.fg, Some(theme.core.accent));
    assert_eq!(rows[1].spans[0].style.fg, Some(theme.core.muted));
    assert_eq!(rows[3].spans[0].style.fg, Some(theme.core.success));
}

#[test]
fn a_wrapped_list_item_hangs_under_its_text() {
    let rows = unicode("- alpha beta gamma delta epsilon\n", 16);
    assert!(rows.len() >= 2);
    assert!(plain(&rows[1]).starts_with("  "), "{:?}", plain(&rows[1]));
    assert!(!plain(&rows[1]).starts_with("• "));
}

#[test]
fn inline_marks_become_styles_and_links_show_their_address() {
    let theme = Theme::default();
    let rows = unicode(
        "use `cargo` and **bold** and ~~gone~~ and [site](https://e.com/x) ok\n",
        80,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(
        plain(&rows[0]).trim_end(),
        "use cargo and bold and gone and site (https://e.com/x) ok"
    );
    assert_eq!(span_with(&rows[0], "cargo").style.fg, Some(theme.surface.code));
    assert!(span_with(&rows[0], "bold").style.add_modifier.contains(Modifier::BOLD));
    assert!(
        span_with(&rows[0], "gone")
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT)
    );
    let link = span_with(&rows[0], "site").style;
    assert_eq!(link.fg, Some(theme.surface.link));
    assert!(link.add_modifier.contains(Modifier::UNDERLINED));
    assert_eq!(
        span_with(&rows[0], "(https://e.com/x)").style.fg,
        Some(theme.core.muted)
    );
}

#[test]
fn a_link_whose_text_is_its_address_shows_it_once() {
    let rows = unicode("[https://e.com](https://e.com)\n", 60);
    assert_eq!(plain(&rows[0]).trim_end(), "https://e.com");
}

#[test]
fn half_a_link_or_a_stray_mark_stays_as_typed() {
    for source in ["[a](b", "[](x)", "[a] (b)", "~", "~~", "a ~~b", "[[a]](b)"] {
        let rows = unicode(&format!("{source}\n"), 40);
        assert_eq!(plain(&rows[0]).trim_end(), source, "{source:?}");
    }
}

#[test]
fn inline_code_preserves_markdown_characters_and_nested_backticks() {
    let theme = Theme::default();
    let rows = unicode("`a * b + c * d` and `arr[0](x)` and ``use `read` tool``\n", 80);
    assert_eq!(
        plain(&rows[0]).trim_end(),
        "a * b + c * d and arr[0](x) and use `read` tool"
    );
    assert_eq!(span_with(&rows[0], "a * b + c * d").style.fg, Some(theme.surface.code));
    assert_eq!(span_with(&rows[0], "arr[0](x)").style.fg, Some(theme.surface.code));
    assert_eq!(
        span_with(&rows[0], "use `read` tool").style.fg,
        Some(theme.surface.code)
    );
}

#[test]
fn link_keeps_balanced_parentheses_in_address() {
    let rows = unicode(
        "[Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) ok\n",
        100,
    );
    assert_eq!(
        plain(&rows[0]).trim_end(),
        "Rust (https://en.wikipedia.org/wiki/Rust_(programming_language)) ok"
    );
}

#[test]
fn a_quote_gets_a_thin_dim_bar_and_italic_muted_text() {
    let theme = Theme::default();
    let rows = unicode("> said so\n", 30);
    assert_eq!(plain(&rows[0]).trim_end(), "▏ said so");
    assert_eq!(rows[0].spans[0].style.fg, Some(theme.surface.dim));
    let text = span_with(&rows[0], "said so").style;
    assert_eq!(text.fg, Some(theme.core.muted));
    assert!(text.add_modifier.contains(Modifier::ITALIC));
}

#[test]
fn a_horizontal_rule_spans_the_pane_in_the_dim_colour() {
    let theme = Theme::default();
    let rows = unicode("---\n", 25);
    assert_eq!(plain(&rows[0]), "─".repeat(25));
    assert_eq!(rows[0].spans[0].style.fg, Some(theme.surface.dim));
}

#[test]
fn a_table_draws_with_the_preset_border_and_ascii_has_only_ascii_structure() {
    let source = "| name | qty |\n|------|-----|\n| apple | 3 |\n| pear | 12 |\n\n";
    let unicode_rows = unicode(source, 40);
    let top = plain(&unicode_rows[0]);
    assert!(
        top.starts_with('╭') && top.contains('┬') && top.trim_end().ends_with('╮'),
        "{top:?}"
    );
    assert!(
        plain(&unicode_rows[1]).starts_with("│ name"),
        "{:?}",
        plain(&unicode_rows[1])
    );
    assert!(plain(&unicode_rows[2]).starts_with('├'));
    assert!(
        unicode_rows
            .iter()
            .any(|row| plain(row).starts_with('╰') && plain(row).contains('┴'))
    );

    let ascii = rows_of(source, 40, SymbolPreset::Ascii, ColorDepth::None, false);
    for row in &ascii {
        assert!(plain(row).is_ascii(), "{:?}", plain(row));
    }
    assert_eq!(plain(&ascii[0]).trim_end(), "+-------+-----+");
    assert_eq!(plain(&ascii[1]).trim_end(), "| name  | qty |");
    assert_eq!(plain(&ascii[2]).trim_end(), "+-------+-----+");
    assert_eq!(plain(&ascii[3]).trim_end(), "| apple | 3   |");
}

#[test]
fn a_table_wider_than_the_pane_wraps_its_cells_and_loses_none_of_their_text() {
    let source =
        "| description | owner |\n|---|---|\n| a very long `text` of [the](https://e.com) task | somebody |\n\n";
    let theme = Theme::default();
    for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
        let rows = rows_of(source, 30, preset, ColorDepth::TrueColor, false);
        for row in &rows {
            assert!(wrap::drawn_width(&plain(row)) <= 30, "{:?}", plain(row));
        }
        let all: String = rows.iter().map(plain).collect::<String>().replace(['│', '|', ' '], "");
        for word in [
            "description",
            "avery",
            "textof",
            "the",
            "https://e.com",
            "task",
            "somebody",
        ] {
            assert!(all.contains(word), "{word} in {all}");
        }
        assert_eq!(span_with(&rows[1], "description").style.fg, Some(theme.surface.heading));
    }
    let rows = unicode(source, 60);
    let cells = rows.iter().find(|row| plain(row).contains("very")).expect("the row");
    assert_eq!(span_with(cells, "text").style.fg, Some(theme.surface.code));
}

#[test]
fn a_table_that_is_still_streaming_is_drawn_as_text_without_panicking() {
    let rows = rows_of(
        "| a | b |\n|---|---|\n| 1 |",
        30,
        SymbolPreset::Unicode,
        ColorDepth::TrueColor,
        true,
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(plain(&rows[2]).trim_end(), "| 1 |");
}

#[test]
fn four_backtick_fences_keep_nested_three_backtick_blocks_and_inline_triple_backticks() {
    let source = "````markdown\n```rust\nfn demo() {}\n```\n````\n";
    let rows = unicode(source, 40);
    let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
    assert_eq!(
        text,
        vec!["▏ markdown", "▏ ```rust", "▏ fn demo() {}", "▏ ```"],
        "4-backtick fence split or kept stray backtick in label: {text:?}"
    );

    let inline_code = unicode("```foo``` bar\n", 40);
    assert_eq!(plain(&inline_code[0]).trim_end(), "foo bar");
}

#[test]
fn intraword_underscores_stay_literal_while_word_bounded_emphasis_still_applies() {
    let ident_rows = unicode("keep foo__bar__baz and _private_field intact\n", 100);
    assert_eq!(
        plain(&ident_rows[0]).trim_end(),
        "keep foo__bar__baz and _private_field intact"
    );

    let emph_rows = unicode("use _italic_ and __bold__ here\n", 100);
    assert_eq!(plain(&emph_rows[0]).trim_end(), "use italic and bold here");
    assert!(
        span_with(&emph_rows[0], "italic")
            .style
            .add_modifier
            .contains(Modifier::ITALIC)
    );
    assert!(
        span_with(&emph_rows[0], "bold")
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    );
}

#[test]
fn spaced_math_operators_stay_literal_while_tight_emphasis_applies() {
    for literal in ["2 * 3 * 4", "2 ** 3 ** 4", "a * b + c * d", "~~ spaced ~~"] {
        let rows = unicode(&format!("{literal}\n"), 80);
        assert_eq!(plain(&rows[0]).trim_end(), literal, "{literal:?}");
    }
    let rows = unicode("run *italic* and **bold** and ~~gone~~\n", 80);
    assert_eq!(plain(&rows[0]).trim_end(), "run italic and bold and gone");
    assert!(
        span_with(&rows[0], "italic")
            .style
            .add_modifier
            .contains(Modifier::ITALIC)
    );
    assert!(span_with(&rows[0], "bold").style.add_modifier.contains(Modifier::BOLD));
    assert!(
        span_with(&rows[0], "gone")
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT)
    );
}

#[test]
fn deep_blockquotes_and_ultra_narrow_tables_keep_text_visible() {
    let quote_rows = unicode(">>>>>>>>>>>> 한글 인용문\n", 14);
    let quote_joined: String = quote_rows.iter().map(plain).collect();
    assert!(quote_joined.contains("한글"), "deep quote hid text: {quote_joined:?}");
    assert!(
        quote_rows.iter().all(|row| wrap::drawn_width(&plain(row)) <= 14),
        "{:?}",
        quote_rows.iter().map(plain).collect::<Vec<_>>()
    );

    let table_rows = unicode("| 항목 | 값 |\n|---|---|\n| 사과 | 3 |\n\n", 6);
    let table_joined: String = table_rows.iter().map(plain).collect();
    assert!(
        table_joined.contains("사과") && table_joined.contains('3'),
        "ultra-narrow table vanished instead of falling back to source: {table_joined:?}"
    );
}

#[test]
fn escaped_marks_entities_and_bracketed_addresses_read_as_what_they_stand_for() {
    for (source, shown) in [
        (r"\*not italic\* and 5 \* 3", "*not italic* and 5 * 3"),
        (r"*a \* b* c", "a * b c"),
        (
            r"C:\Users\me and dir\.git and \\server",
            r"C:\Users\me and dir\.git and \\server",
        ),
        (r"`a \* &lt;`", r"a \* &lt;"),
        ("a &lt;tag&gt; &amp; b&nbsp;c &copy;", "a <tag> & b c &copy;"),
        ("see <https://e.com/a_b_c> now", "see https://e.com/a_b_c now"),
        ("Vec<String> <br> x < y", "Vec<String>"),
        ("![shot](a.png) wow!", "shot (a.png) wow!"),
        ("**use `a**b` here**", "use a**b here"),
    ] {
        let rows = unicode(&format!("{source}\n"), 80);
        assert_eq!(plain(&rows[0]).trim_end(), shown, "{source:?}");
    }
}

#[test]
fn a_block_inside_a_list_starts_where_its_fence_does() {
    let source = "1. one\n   ```sh\n   if a; then\n     b\n   fi\n x\n   ```\n2. two<br>more\n";
    let text: Vec<String> = unicode(source, 40)
        .iter()
        .map(|row| plain(row).trim_end().to_string())
        .collect();
    assert_eq!(
        text,
        [
            "1. one",
            "▏ sh",
            "▏ if a; then",
            "▏   b",
            "▏ fi",
            "▏ x",
            "2. two",
            "   more"
        ]
    );
}

#[test]
fn a_quote_draws_the_lists_and_headings_it_holds() {
    let text: Vec<String> = unicode("> ## Note\n> - one\n>   1. two\n> - [x] three\n", 40)
        .iter()
        .map(|row| plain(row).trim_end().to_string())
        .collect();
    assert_eq!(text, ["▏ Note", "▏ • one", "▏   1. two", "▏ ☑ three"]);
}

#[test]
fn a_quote_draws_the_code_block_and_the_alert_it_holds() {
    let text: Vec<String> = unicode(
        "> [!WARNING]\n> ```c\n> > *a = b * c;\n>\n>     **x**\n> ```\n> *done*\n> ~~~\n> open\nafter *it*\n",
        40,
    )
    .iter()
    .map(|row| plain(row).trim_end().to_string())
    .collect();
    assert_eq!(
        text,
        [
            "▏ Warning",
            "▏ c",
            "▏ > *a = b * c;",
            "▏",
            "▏     **x**",
            "▏ done",
            "▏ open",
            "after it"
        ]
    );
}

#[test]
fn emoji_written_as_two_characters_neither_push_text_off_a_row_nor_bend_a_table() {
    let words: String = (0..12).map(|at| format!("⚠️ 경고{at} ")).collect();
    let rows = unicode(&words, 30);
    let text: String = rows.iter().map(plain).collect();
    assert_eq!(text, words.trim_end());
    for row in &rows {
        assert!(row.width() <= 30, "{:?}", plain(row));
    }

    let table = "| 상태 | 비고 |\n|---|---|\n| ⚠️ 주의 | 👩\u{200d}💻 |\n| ✅ | 🇰🇷 e\u{301} |\n| 끝 | 1️⃣ |\n\n";
    let rows = unicode(table, 40);
    let wide = rows[0].width();
    for row in rows.iter().filter(|row| !plain(row).is_empty()) {
        assert_eq!(row.width(), wide, "{:?}", plain(row));
    }
}

#[test]
fn bold_and_italic_together_leave_no_star() {
    let shown = |text: &str| {
        unicode(text, 60)
            .iter()
            .map(plain)
            .collect::<String>()
            .trim_end()
            .to_string()
    };
    assert_eq!(shown("***both*** end\n"), "both end");
    assert_eq!(shown("**bold *inner*** end\n"), "bold inner end");
    assert_eq!(shown("**bold** and *it*\n"), "bold and it");
    assert_eq!(shown("2 ** 3 ** 4\n"), "2 ** 3 ** 4");
    // Non-emphasis `*` inside code spans, escapes, math, links, or closed
    // spans must not be miscounted as open italics.
    assert_eq!(shown("***glob `*.rs`***\n"), "glob *.rs");
    assert_eq!(shown("**match `*`***fast*\n"), "match *fast");
    assert_eq!(shown("***a \\* b***\n"), "a * b");
    assert_eq!(shown("**a \\* b***it*\n"), "a * bit");
    assert_eq!(shown("***2 * 3***\n"), "2 * 3");
    assert_eq!(shown("**2 * 3***it*\n"), "2 * 3it");
    assert_eq!(shown("**[x](https://e.com/*)***it*\n"), "x (https://e.com/*)it");
    assert_eq!(shown("**~~a *b~~***it*\n"), "a *bit");
    let rows = unicode("***both***\n", 60);
    let styled = rows[0]
        .spans
        .iter()
        .find(|span| span.content == "both")
        .expect("the word");
    assert!(styled.style.add_modifier.contains(Modifier::BOLD | Modifier::ITALIC));
}

#[test]
fn a_line_written_under_a_list_item_is_drawn_under_its_text() {
    let rows = unicode(
        "1. one\n   under\n   - two\n     under\n\n     and on\n- [ ] box\n      deep\nafter\n  as typed\n",
        40,
    );
    let drawn: Vec<String> = rows.iter().map(plain).collect();
    assert_eq!(
        drawn,
        [
            "1. one",
            "   under",
            "  • two",
            "    under",
            "",
            "    and on",
            "☐ box",
            "  deep",
            "after",
            "  as typed"
        ]
    );
}

#[test]
fn every_row_of_a_quote_has_its_bars() {
    let rows = unicode("> - a quoted item that wraps\n>> deeper text that wraps as well\n", 18);
    let drawn: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
    assert_eq!(
        drawn,
        [
            "▏ • a quoted item",
            "▏   that wraps",
            "▏ ▏ deeper text",
            "▏ ▏ that wraps as",
            "▏ ▏ well"
        ]
    );
    let ascii = rows_of("> words that go on", 12, SymbolPreset::Ascii, ColorDepth::None, false);
    assert!(ascii.iter().all(|row| plain(row).starts_with("| ")), "{ascii:?}");
}

#[test]
fn a_quoted_table_is_a_table_behind_the_bar() {
    let rows = unicode(
        "> before\n> | a | b |\n> |---|---|\n> | 1 | 2 |\n> a | b\n\n> x | y\n",
        30,
    );
    let drawn: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
    assert!(
        drawn
            .iter()
            .filter(|row| !row.is_empty())
            .all(|row| row.starts_with("▏ ")),
        "{drawn:?}"
    );
    assert!(drawn.iter().any(|row| row.contains("│ 1 │ 2 │")), "{drawn:?}");
    assert!(!drawn.iter().any(|row| row.contains("---")), "{drawn:?}");
    assert_eq!(drawn.last().unwrap(), "▏ x | y");

    // A quoted heading containing a pipe flushes the preceding quoted table rather than joining it.
    let with_heading = unicode("> | a | b |\n> |---|---|\n> | 1 | 2 |\n> ## A | B\n", 30);
    let heading_lines: Vec<String> = with_heading
        .iter()
        .map(|row| plain(row).trim_end().to_string())
        .collect();
    assert_eq!(heading_lines.last().unwrap(), "▏ A | B");

    // Continuation lines with pipes or following an unindented fenced line stay aligned under nested list items.
    let continued = unicode(
        "1. one\n   - two\n     run a | b\n     ```\ncol0\n     ```\n     still under\n",
        40,
    );
    let continued_lines: Vec<String> = continued.iter().map(plain).collect();
    assert!(
        continued_lines.contains(&"    run a | b".to_string()),
        "{continued_lines:?}"
    );
    assert_eq!(continued_lines.last().unwrap(), "    still under");
}
