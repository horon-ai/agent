use super::*;

/// A PNG of `width` by `height` pixels, one colour.
fn png(width: u32, height: u32) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 40]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(picture)
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .expect("encode");
    bytes
}

fn text(line: &Line<'_>) -> String {
    line.spans.iter().map(|span| span.content.as_ref()).collect()
}

#[test]
fn a_large_or_unusual_image_is_sent_as_a_png_within_the_cap() {
    let image = Image::from_bytes(png(3000, 10)).expect("image");
    assert_eq!(
        (image.width, image.height),
        (3000, 10),
        "the card names the pasted size"
    );
    let sent = base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .expect("base64");
    let decoded = image::load_from_memory(&sent).expect("decode");
    assert_eq!(decoded.width(), MAX_SIDE);
    assert!(Image::from_bytes(b"not an image".to_vec()).is_err());
}

#[test]
fn clipboard_hex_is_decoded_and_malformed_hex_is_refused() {
    assert_eq!(decode_hex("89504e47"), Ok(vec![0x89, 0x50, 0x4e, 0x47]));
    assert!(decode_hex("895").is_err());
    assert!(decode_hex("zz").is_err());
}

fn image_anchor(id: u32) -> char {
    crate::anchor::char_for(crate::anchor::Kind::Image, id).expect("an image id")
}

#[test]
fn a_send_names_each_image_where_its_chip_sat() {
    let mut attachments = Attachments::default();
    let first = attachments
        .attach_image(Image::from_bytes(png(1, 1)).expect("image"))
        .expect("anchor");
    let second = attachments
        .attach_image(Image::from_bytes(png(2, 2)).expect("image"))
        .expect("anchor");
    let pasted = attachments.attach_text("one\ntwo".to_string()).expect("anchor");
    let stranger = image_anchor(999);

    let (line, images) = attachments.outgoing(&format!("x{second} y {first} {pasted}!{stranger}"));
    assert_eq!(line, format!("x[Image #2] y [Image #1] one\ntwo!{stranger}"));
    let sent = |bytes: Vec<u8>| base64::engine::general_purpose::STANDARD.encode(bytes);
    assert_eq!(
        images,
        vec![
            ("image/png".to_string(), sent(png(1, 1))),
            ("image/png".to_string(), sent(png(2, 2))),
        ],
        "the images follow in the order they were added"
    );
    assert_eq!(attachments.outgoing("plain"), ("plain".to_string(), Vec::new()));
    assert_eq!(
        attachments.expand_texts(&format!("{first} {pasted}")),
        Some(format!("{first} one\ntwo"))
    );
    assert_eq!(attachments.expand_texts(&format!("{first} only")), None);
}

#[test]
fn a_copy_and_the_external_editor_each_read_the_anchors_their_way() {
    let mut attachments = Attachments::default();
    let first = attachments
        .attach_image(Image::from_bytes(png(1, 1)).expect("image"))
        .expect("anchor");
    let second = attachments
        .attach_image(Image::from_bytes(png(1, 1)).expect("image"))
        .expect("anchor");
    let pasted = attachments.attach_text("body".to_string()).expect("anchor");
    let draft = format!("a{second} b {first} {pasted}");

    assert_eq!(attachments.plain(&draft), "a b  body");
    assert_eq!(attachments.to_editor(&draft), "a[Image #2] b [Image #1] body");
    let edited = "[Image #1] then [Image #2], not [Image #3] or [Image #x]\u{100007}";
    assert_eq!(
        attachments.from_editor(edited, &draft),
        format!("{first} then {second}, not [Image #3] or [Image #x]")
    );
}

#[test]
fn the_band_draws_one_card_per_attachment_in_the_order_of_the_draft() {
    let mut attachments = Attachments::default();
    let wide = attachments
        .attach_image(Image::from_bytes(png(1568, 384)).expect("image"))
        .expect("anchor");
    let eleven: Vec<String> = (1..=11).map(|line| format!("line {line} of the paste")).collect();
    let pasted = attachments.attach_text(eleven.join("\n")).expect("anchor");
    let numbers = crate::anchor::Numbers::of(format!("see {pasted} and {wide}").chars());

    let lines = attachments.band_lines(&numbers, 80);
    assert_eq!(lines.len(), usize::from(BAND_ROWS));
    assert_eq!(text(&lines[0]), "", "a blank row parts the band from the conversation");
    let top = text(&lines[1]);
    assert_eq!(top, "╭── 📄 #1 ───╮  ╭── 📷 #1 ───╮");
    // The wide picture is three pixels tall, centred on the card's second row.
    assert_eq!(text(&lines[2]), "│line 1 of th│  │            │");
    assert_eq!(text(&lines[3]), "│line 2 of th│  │▀▀▀▀▀▀▀▀▀▀▀▀│");
    let bottom = text(&lines[lines.len() - 1]);
    assert_eq!(bottom, "╰ +11 lines ─╯  ╰─ 1568x384 ─╯");
    for line in &lines[1..] {
        assert_eq!(text(line).width(), 2 * CARD_WIDTH + CARD_GAP, "{:?}", text(line));
    }
    // A text with only the image draws one card, numbered for that text.
    let mut later = Attachments::default();
    later.attach_image(Image::from_bytes(png(1, 1)).expect("image"));
    let second = later
        .attach_image(Image::from_bytes(png(1, 1)).expect("image"))
        .expect("anchor");
    let alone = crate::anchor::Numbers::of([second]);
    assert!(text(&later.band_lines(&alone, 80)[1]).starts_with("╭── 📷 #1 ───╮"));
}

#[test]
fn the_band_goes_when_there_is_no_attachment_or_no_room() {
    let mut attachments = Attachments::default();
    let first = attachments
        .attach_image(Image::from_bytes(png(2, 2)).expect("image"))
        .expect("anchor");
    let second = attachments
        .attach_image(Image::from_bytes(png(2, 2)).expect("image"))
        .expect("anchor");
    let none = crate::anchor::Numbers::of("no chips".chars());
    assert_eq!(attachments.band_rows(&none, 80), 0);
    assert!(attachments.band_lines(&none, 80).is_empty());
    let numbers = crate::anchor::Numbers::of([first, second]);
    assert_eq!(attachments.band_rows(&numbers, 13), 0, "narrower than one card");
    assert_eq!(attachments.band_rows(&numbers, 14), BAND_ROWS);
    assert!(text(&attachments.band_lines(&numbers, 30)[1]).contains("📷 #2"));
    assert!(!text(&attachments.band_lines(&numbers, 29)[1]).contains("📷 #2"));
}

#[test]
fn a_paste_past_ten_lines_or_a_thousand_characters_becomes_an_attachment() {
    assert!(!collapses(&["x"; 10].join("\n")));
    assert!(collapses(&["x"; 11].join("\n")));
    assert!(!collapses(&"y".repeat(1000)));
    assert!(collapses(&"y".repeat(1001)));
}

#[test]
fn a_drop_attaches_images_only_when_every_path_is_one() {
    let directory = tempfile::tempdir().expect("dir");
    let shot = directory.path().join("my shot.PNG");
    let photo = directory.path().join("b.jpg");
    std::fs::write(&shot, png(2, 2)).expect("write");
    std::fs::write(&photo, png(2, 2)).expect("write");
    let notes = directory.path().join("notes.txt");
    std::fs::write(&notes, "hi").expect("write");
    let shot_text = shot.display().to_string();
    let photo_text = photo.display().to_string();

    let escaped = shot_text.replace(' ', "\\ ");
    assert_eq!(
        image_paths(&format!("{escaped} '{photo_text}'")),
        Some(vec![shot.clone(), photo.clone()])
    );
    assert_eq!(
        image_paths(&format!("{escaped}\n{photo_text}\n")),
        Some(vec![shot.clone(), photo.clone()])
    );
    assert_eq!(
        image_paths(&shot_text),
        Some(vec![shot.clone()]),
        "an unescaped screenshot name"
    );
    assert_eq!(
        image_paths(&format!("file://{}", shot_text.replace(' ', "%20"))),
        Some(vec![shot.clone()])
    );
    assert_eq!(image_paths(&format!("  \"{shot_text}\"\n")), Some(vec![shot]));
    assert_eq!(image_paths(&format!("{photo_text} {}", notes.display())), None);
    assert_eq!(
        image_paths(&directory.path().join("gone.png").display().to_string()),
        None
    );
    assert_eq!(image_paths("look at this\nand that"), None);
}
