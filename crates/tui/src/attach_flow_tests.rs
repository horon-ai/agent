//! Attachments from the key or paste that makes one to the command that sends
//! it: the chip goes in at the caret, the band shows its card, the send names
//! the image where the chip sat, and every way a draft comes back keeps it.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::{Action, App, Message};
use crate::sdk_bridge::Command;

fn app() -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    App::new("socket · session".to_string(), receiver)
}

fn press(app: &mut App, code: KeyCode) -> Option<Action> {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn type_text(app: &mut App, text: &str) {
    for character in text.chars() {
        press(app, KeyCode::Char(character));
    }
}

/// A one-colour PNG of `width` by `height` pixels.
fn png(width: u32, height: u32) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 40]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(picture)
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .expect("encode");
    bytes
}

fn attach(app: &mut App, width: u32, height: u32) {
    app.attach_image(crate::attachments::Image::from_bytes(png(width, height)));
}

/// The screen's rows, a wide character's second cell left out so a row reads
/// as the text on it.
fn screen(app: &mut App, width: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).expect("a test terminal");
    crate::draw(&mut terminal, app).expect("a frame");
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            let mut row = String::new();
            let mut skip = 0;
            for x in 0..buffer.area.width {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let symbol = buffer[(x, y)].symbol();
                skip = unicode_width::UnicodeWidthStr::width(symbol).saturating_sub(1);
                row.push_str(symbol);
            }
            row.trim_end().to_string()
        })
        .collect()
}

/// What the bridge is handed for `action`.
fn dispatched(app: &mut App, action: Action) -> Command {
    let (sender, receiver) = std::sync::mpsc::channel();
    crate::loop_io::dispatch(app, &sender, action);
    receiver.try_recv().expect("a command for the bridge")
}

fn sent(app: &mut App) -> (String, Vec<(String, String)>) {
    let action = press(app, KeyCode::Enter).expect("enter sends the draft");
    match dispatched(app, action) {
        Command::Text(text, images) => (text, images),
        other => panic!("not a message: {other:?}"),
    }
}

#[test]
fn a_chip_goes_in_where_the_caret_is_and_its_card_above_the_status_line() {
    let mut app = app();
    type_text(&mut app, "asdf");
    attach(&mut app, 974, 908);
    type_text(&mut app, "asdf");
    let rows = screen(&mut app, 80);
    let input = rows
        .iter()
        .rposition(|row| row.contains("asdf📷 #1 asdf"))
        .unwrap_or_else(|| panic!("the chip is not between the words:\n{}", rows.join("\n")));
    let top = rows
        .iter()
        .position(|row| row.starts_with("╭── 📷 #1 ───╮"))
        .unwrap_or_else(|| panic!("no card:\n{}", rows.join("\n")));
    assert_eq!(rows[top + 5], "╰─ 974x908 ──╯");
    assert!(top + 5 < input, "the card sits above the draft:\n{}", rows.join("\n"));
    assert_eq!(rows[top - 1], "", "a blank row parts the band from the conversation");

    // The narrowest screen the client draws still has room for the card and
    // keeps the chip whole in the text.
    let rows = screen(&mut app, 20);
    assert!(
        rows.iter().any(|row| row.contains("asdf📷 #1 asdf")),
        "{}",
        rows.join("\n")
    );
    assert!(
        rows.iter().any(|row| row.starts_with("╭── 📷 #1 ───╮")),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn a_send_names_each_image_where_its_chip_sat_and_numbers_them_by_arrival() {
    let mut app = app();
    type_text(&mut app, "compare ");
    attach(&mut app, 1, 1);
    type_text(&mut app, "with ");
    attach(&mut app, 2, 2);
    // The caret goes back to the start, and a third image lands there.
    press(&mut app, KeyCode::Home);
    attach(&mut app, 3, 3);
    let (text, images) = sent(&mut app);
    assert_eq!(text, "[Image #3] compare [Image #1] with [Image #2] ");
    let sizes: Vec<u32> = images
        .iter()
        .map(|(_, data)| {
            let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).expect("base64");
            image::load_from_memory(&bytes).expect("an image").width()
        })
        .collect();
    assert_eq!(sizes, [1, 2, 3], "the images follow in the order they were added");
}

#[test]
fn deleting_a_chip_drops_its_image_and_renumbers_the_rest() {
    let mut app = app();
    attach(&mut app, 1, 1);
    attach(&mut app, 2, 2);
    // The caret is after the second chip's space: two presses take the space
    // and the chip, the first chip stays.
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Backspace);
    let rows = screen(&mut app, 80);
    assert!(rows.iter().any(|row| row.starts_with("╭── 📷 #1 ───╮")));
    assert!(!rows.iter().any(|row| row.contains("#2")), "{}", rows.join("\n"));
    let (text, images) = sent(&mut app);
    assert_eq!((text.as_str(), images.len()), ("[Image #1] ", 1));
}

#[test]
fn a_long_paste_is_one_chip_whose_text_is_sent_in_its_place() {
    let mut app = app();
    type_text(&mut app, "see ");
    let pasted: Vec<String> = (1..=11).map(|line| format!("row {line}")).collect();
    app.on_paste(&pasted.join("\r\n"));
    type_text(&mut app, "ok");
    let rows = screen(&mut app, 80);
    assert!(
        rows.iter().any(|row| row.contains("see 📄 #1 ok")),
        "{}",
        rows.join("\n")
    );
    assert!(
        rows.iter().any(|row| row.starts_with("╰ +11 lines ─╯")),
        "{}",
        rows.join("\n")
    );
    let (text, images) = sent(&mut app);
    assert_eq!(text, format!("see {} ok", pasted.join("\n")));
    assert!(images.is_empty());

    // Ten lines are still typed into the draft as text, and so are twelve
    // blank ones, which would otherwise send a blank message.
    let mut app = self::app();
    app.on_paste(&pasted[..10].join("\n"));
    assert_eq!(app.input.text(), pasted[..10].join("\n"));
    let mut app = self::app();
    app.on_paste(&"\n".repeat(12));
    assert!(app.input.numbers().is_empty());
}

#[test]
fn history_a_queue_edit_and_a_refused_send_bring_the_chip_back() {
    let mut app = app();
    type_text(&mut app, "look ");
    attach(&mut app, 1, 1);
    let draft = app.input.text();
    let (text, _) = sent(&mut app);
    assert_eq!(text, "look [Image #1] ");

    // The harness refused it: the draft comes back with its chip.
    app.send_failed(&text, "the harness refused it", false);
    assert_eq!(app.input.text(), draft);
    assert!(!app.input.numbers().is_empty());

    // `up` recalls the sent draft with its chip.
    app.input.clear();
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), draft);

    // A queued message taken back into the editor keeps its chip.
    app.input.clear();
    app.queue.push(Message::new(draft.clone(), None));
    app.open_queue();
    app.queue_panel_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.input.text(), draft);
    let (text, images) = sent(&mut app);
    assert_eq!((text.as_str(), images.len()), ("look [Image #1] ", 1));
}

#[test]
fn a_command_line_keeps_its_chip_and_says_why_it_was_not_sent() {
    let mut app = app();
    type_text(&mut app, "/model x ");
    attach(&mut app, 1, 1);
    let pasted: Vec<String> = (1..=11).map(|line| format!("row {line}")).collect();
    app.on_paste(&pasted.join("\n"));
    let draft = app.input.text();
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.input.text(), draft);
    let warned = app.transcript.items().iter().any(|item| {
        matches!(item, crate::transcript::Item::Warning(text) if text.contains("an attached image is sent with a message"))
    });
    assert!(warned, "{:?}", app.transcript.items().last());
}

#[test]
fn a_typed_or_pasted_private_character_is_never_an_attachment() {
    let mut app = app();
    let forged = crate::anchor::char_for(crate::anchor::Kind::Image, 1).expect("an anchor");
    press(&mut app, KeyCode::Char(forged));
    app.on_paste(&format!("a{forged}b"));
    assert_eq!(app.input.text(), "ab");
    assert!(app.input.numbers().is_empty());
    // An icon-font glyph from plane 15 (a Nerd Font folder) is text as ever.
    press(&mut app, KeyCode::Char('\u{F024B}'));
    app.on_paste("\u{F024B}");
    assert_eq!(app.input.text(), "ab\u{F024B}\u{F024B}");
}

#[test]
fn a_draft_without_attachments_sends_exactly_as_typed() {
    let mut app = app();
    type_text(&mut app, "  plain words ");
    let (text, images) = sent(&mut app);
    assert_eq!((text.as_str(), images.len()), ("  plain words ", 0));
}

#[test]
fn a_suggestion_that_would_bring_back_a_chip_is_not_offered() {
    use crate::settings::Sources;
    use crate::settings::layers::LayerSet;

    let mut app = app();
    let directory = tempfile::tempdir().expect("a temporary directory");
    let global = directory.path().join("tui.toml");
    std::fs::write(&global, "[editor]\nsuggestions = true\n").expect("write the settings");
    let sources = Sources {
        global,
        project: None,
        configs: Vec::new(),
    };
    let mut warnings = Vec::new();
    let mut layers = LayerSet::new(&sources);
    layers.refresh(&mut warnings);
    let (settings, _) = layers.resolve(|_: &str| None);
    app.refresh_settings(&settings);
    let chip = crate::anchor::char_for(crate::anchor::Kind::Image, 1).expect("an anchor");
    app.history.record(&format!("hello {chip} world"));
    app.history.record("help me");
    type_text(&mut app, "hel");
    app.sync_suggestions();
    assert_eq!(app.ghost_suffix(), Some("p me"));
    type_text(&mut app, "lo");
    app.sync_suggestions();
    assert_eq!(app.ghost_suffix(), None);
}

#[test]
fn a_sent_image_is_a_chip_in_the_conversation_whether_live_or_read_back() {
    let mut app = app();
    let directory = tempfile::tempdir().expect("a temporary directory");
    let recording = directory.path().join("session.rec");
    app.start_recording(recording.clone());
    type_text(&mut app, "look ");
    attach(&mut app, 1, 1);
    type_text(&mut app, "here");
    let draft = app.input.text();
    assert!(matches!(press(&mut app, KeyCode::Enter), Some(Action::Send(_))));
    // A line read back from the harness carries the marker the anchor became.
    app.transcript.push_user_stored("[Image #1] restored".to_string(), None);
    let rows = screen(&mut app, 80);
    assert!(
        rows.iter().any(|row| row.contains("look 📷 #1 here")),
        "{}",
        rows.join("\n")
    );
    assert!(
        rows.iter().any(|row| row.contains("📷 #1 restored")),
        "{}",
        rows.join("\n")
    );

    // The live line keeps its anchors, so the refused send still finds it.
    let users = |app: &App| {
        app.transcript
            .items()
            .iter()
            .filter(|item| matches!(item, crate::transcript::Item::User(_)))
            .count()
    };
    assert_eq!(users(&app), 2);
    app.send_failed("look [Image #1] here", "refused", false);
    assert_eq!(users(&app), 1);
    assert_eq!(app.input.text(), draft);

    // A note keys the line by its marker, so it stays on it after a resume.
    let live = crate::transcript::Item::User(draft.clone());
    let replayed = crate::transcript::Item::User("look [Image #1] here".to_string());
    let keys = crate::notes::keyed(std::slice::from_ref(&live), &[]);
    let replayed_keys = crate::notes::keyed(&[replayed], &[]);
    assert_eq!(
        keys[0].as_ref().map(|keyed| keyed.key),
        replayed_keys[0].as_ref().map(|keyed| keyed.key)
    );
    assert_eq!(crate::notes::excerpt(&live).as_deref(), Some("look [Image #1] here"));

    // The recording holds the marker, not this client's anchor.
    let recorded = std::fs::read_to_string(&recording).expect("the recording");
    assert!(recorded.contains("look [Image #1] here"), "{recorded}");
    assert!(!crate::anchor::contains(&recorded));
}

#[test]
fn the_queue_and_the_draft_list_show_an_attachment_as_its_chip() {
    let mut app = app();
    attach(&mut app, 1, 1);
    type_text(&mut app, "queued");
    let draft = app.input.text();
    app.input.clear();
    app.queue.push(Message::new(draft.clone(), None));
    let rows = screen(&mut app, 80);
    assert!(
        rows.iter().any(|row| row.contains("📷 #1 queued")),
        "{}",
        rows.join("\n")
    );

    app.queue.clear();
    app.history.record(&draft);
    app.open_history_search();
    let rows = screen(&mut app, 80);
    assert!(
        rows.iter().any(|row| row.contains("📷 #1 queued")),
        "{}",
        rows.join("\n")
    );
    assert!(
        !rows.iter().any(|row| crate::anchor::contains(row)),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn a_line_without_markers_draws_as_before() {
    let style = ratatui::style::Style::default();
    let spans = crate::item_lines::chip_spans("no [Image #] or [Image #0] here", style);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].content, "no [Image #] or [Image #0] here");
}
