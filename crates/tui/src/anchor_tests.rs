use super::*;

fn image(id: u32) -> char {
    char_for(Kind::Image, id).expect("an image id in range")
}

#[test]
fn an_anchor_names_its_kind_and_id_and_no_other_character_does() {
    assert_eq!(decode(image(1)), Some((Kind::Image, 1)));
    let text = char_for(Kind::Text, LAST_ID).expect("the last text id");
    assert_eq!(decode(text), Some((Kind::Text, LAST_ID)));
    assert_eq!(char_for(Kind::Image, 0), None);
    assert_eq!(char_for(Kind::Image, LAST_ID + 1), None);
    // A Nerd Font icon in plane 15, the edges of plane 16 and the gap between
    // the two kinds are not anchors.
    for other in [
        'a',
        '한',
        '📷',
        '\u{F0001}',
        '\u{100000}',
        '\u{107FFE}',
        '\u{108000}',
        '\u{10FFFF}',
    ] {
        assert_eq!(decode(other), None, "{other:?}");
    }
}

#[test]
fn outside_text_loses_plane_16_and_keeps_icon_font_glyphs() {
    assert_eq!(strip("a\u{100001}b\u{10FFFE}c \u{F0001}한"), "abc \u{F0001}한");
    assert!(matches!(strip("plain 한글"), Cow::Borrowed("plain 한글")));
}

#[test]
fn each_kind_counts_its_attachments_in_the_order_they_were_added() {
    let pasted = char_for(Kind::Text, 2).expect("a text id");
    let numbers = Numbers::of(format!("{} x {pasted} {} {}", image(7), image(3), image(7)).chars());
    assert_eq!(numbers.number(image(3)), Some((Kind::Image, 1)));
    assert_eq!(numbers.number(image(7)), Some((Kind::Image, 2)));
    assert_eq!(numbers.number(pasted), Some((Kind::Text, 1)));
    assert_eq!(numbers.number(image(5)), None, "an image the text does not hold");
}

#[test]
fn a_chip_takes_the_cells_it_is_drawn_with() {
    assert_eq!(label(Kind::Image, 1), "📷 #1");
    assert_eq!(label(Kind::Text, 10), "📄 #10");
    assert_eq!(label(Kind::Image, 1).width(), label_cells(1));
    assert_eq!(label(Kind::Text, 10).width(), label_cells(10));
    let numbers = Numbers::of([image(1)]);
    assert_eq!(numbers.text_cells(&format!("ab{} c", image(1))), 9);
}

#[test]
fn a_sent_text_names_each_image_where_its_anchor_sat() {
    let text = format!("x{} y {}", image(2), image(1));
    assert_eq!(markers(&text), "x[Image #2] y [Image #1]");
    assert_eq!(labels(&text), "x📷 #2 y 📷 #1");
    assert!(matches!(markers("no images"), Cow::Borrowed("no images")));
}

#[test]
fn chip_colours_start_from_omp_orange_and_green() {
    assert_eq!(color(Kind::Image, 1), Color::Rgb(0xff, 0xb3, 0x66));
    assert_eq!(color(Kind::Text, 1), Color::Rgb(0x69, 0xdc, 0x9e));
    assert_ne!(color(Kind::Image, 1), color(Kind::Image, 2));
}
