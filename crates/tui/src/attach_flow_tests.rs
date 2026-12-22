//! Attachments from the key or paste that makes one to the command that sends
//! it: the chip goes in at the caret, the band shows its card, the send names
//! the image where the chip sat, and every way a draft comes back keeps it.

use crate::app::{Action, App};
use crate::sdk_bridge::Command;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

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

/// What the bridge is handed for `action`.
fn dispatched(app: &mut App, action: Action) -> Command {
    let (queue, receiver) = std::sync::mpsc::channel();
    let commands = crate::wake::Waking::new(queue, std::thread::current());
    crate::loop_io::dispatch(app, &commands, action);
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
