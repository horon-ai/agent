//! What the draft carries besides typed text: pasted images and long pasted
//! text.
//!
//! An attachment sits in the draft as one anchor character (`crate::anchor`)
//! where it was put, drawn there as its chip, `📷 #N` or `📄 #N`. Above the
//! status line a band shows one card per attachment the draft holds, in the
//! order the draft holds them, the way omp draws its attachment band: the chip
//! on the top border, the picture or the first lines inside, and the size or
//! the length on the bottom border.
//!
//! The store keeps every attachment this client made, by id, so a queued,
//! steered, recalled or refused message still finds what its anchors name. A
//! send resolves the anchors in one place, [`Attachments::outgoing`]: an image
//! becomes the `[Image #N]` marker the model reads where the chip was, `N`
//! counting that message's images, and its data joins the message's images in
//! that order; a text attachment becomes its text.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

/// Columns of image inside one thumbnail card, the inside of omp's 12×4 card.
const THUMB_COLS: u32 = 12;
/// Rows of image inside one thumbnail card; each row is two pixels.
const THUMB_ROWS: u32 = 4;
/// Cells one card takes: the image and a side on each edge.
const CARD_WIDTH: usize = THUMB_COLS as usize + 2;
/// Blank cells between two cards.
const CARD_GAP: usize = 2;
/// Rows the card panel takes: the image and a border above and below it.
pub const PANEL_ROWS: u16 = THUMB_ROWS as u16 + 2;
/// Rows the attachment band takes: a blank row, then the cards with their
/// top and bottom borders.
pub const BAND_ROWS: u16 = THUMB_ROWS as u16 + 3;
/// Lines of a long paste after which it becomes a text attachment.
const PASTE_MAX_LINES: usize = 10;
/// Characters of a paste after which it becomes a text attachment.
const PASTE_MAX_CHARS: usize = 1000;
/// The longest side an image is sent with; a larger one is scaled down first.
const MAX_SIDE: u32 = 2000;
/// The largest encoded image sent as it was pasted; a larger one is re-encoded.
const MAX_BYTES: usize = 3_500_000;
/// Extensions a pasted path is read as an image for.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg"];
/// The colour of a skill block, drawn where its address sits in the draft.
pub(crate) const SKILL_COLOR: Color = Color::Rgb(198, 120, 221);
/// The colour of an image block's number.
const IMAGE_COLOR: Color = Color::Rgb(126, 211, 151);
/// The card borders, one per image number in turn.
const CARD_COLORS: [Color; 4] = [
    Color::Rgb(97, 175, 239),
    Color::Rgb(198, 120, 221),
    Color::Rgb(126, 211, 151),
    Color::Rgb(229, 192, 123),
];

/// Why an image could not be attached, phrased for the warning line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageError(String);

impl From<String> for ImageError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for ImageError {
    fn from(message: &str) -> Self {
        Self(message.to_string())
    }
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One pasted image: what is sent and what the card draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The media type the provider reads the data as.
    media_type: String,
    /// The encoded image, base64.
    data: String,
    /// The pasted image's own size, drawn under its card.
    width: u32,
    height: u32,
    /// The card's picture: `cols` by `pixel_rows` colours, row by row.
    cols: u32,
    pixel_rows: u32,
    pixels: Vec<[u8; 3]>,
}

impl Image {
    /// Decode an image, keep a small picture of it, and make it sendable.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, ImageError> {
        let format = image::guess_format(&bytes).map_err(|error| format!("not an image: {error}"))?;
        let decoded = image::load_from_memory(&bytes).map_err(|error| format!("cannot read the image: {error}"))?;
        let (width, height) = (decoded.width(), decoded.height());
        if width == 0 || height == 0 {
            return Err("the image is empty".into());
        }
        let passes = matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg)
            && bytes.len() <= MAX_BYTES
            && width.max(height) <= MAX_SIDE;
        let (media_type, encoded) = if passes {
            let media_type = if format == image::ImageFormat::Png {
                "image/png"
            } else {
                "image/jpeg"
            };
            (media_type.to_string(), bytes)
        } else {
            // Formats a provider may refuse, and pictures larger than it takes,
            // are sent as a PNG no wider or taller than the cap.
            let mut out = Vec::new();
            if width.max(height) > MAX_SIDE {
                let scaled = decoded.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle);
                scaled
                    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                    .map_err(|error| format!("cannot encode the image: {error}"))?;
            } else {
                decoded
                    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                    .map_err(|error| format!("cannot encode the image: {error}"))?;
            }
            ("image/png".to_string(), out)
        };
        // A cell is about twice as tall as it is wide, and each cell holds two
        // pixels stacked, so the picture's pixels come out roughly square.
        let fit = f64::min(
            f64::from(THUMB_COLS) / f64::from(width),
            f64::from(THUMB_ROWS * 2) / f64::from(height),
        );
        let cols = scaled_side(width, fit, THUMB_COLS);
        let pixel_rows = scaled_side(height, fit, THUMB_ROWS * 2);
        let small = decoded
            .resize_exact(cols, pixel_rows, image::imageops::FilterType::Triangle)
            .to_rgb8();
        let pixels = small.pixels().map(|pixel| pixel.0).collect();
        Ok(Self {
            media_type,
            data: base64::engine::general_purpose::STANDARD.encode(encoded),
            width,
            height,
            cols,
            pixel_rows,
            pixels,
        })
    }

    /// The colour at a pixel of the card's picture, if the picture covers it.
    fn pixel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.cols || y >= self.pixel_rows {
            return None;
        }
        let [r, g, b] = self.pixels[(y * self.cols + x) as usize];
        Some(Color::Rgb(r, g, b))
    }
}

/// One side of a picture scaled by `fit`, at least one pixel and at most `cap`.
fn scaled_side(side: u32, fit: f64, cap: u32) -> u32 {
    let scaled = (f64::from(side) * fit).round();
    if scaled < 1.0 {
        1
    } else if scaled >= f64::from(cap) {
        cap
    } else {
        // Rounded and inside `1..cap`, so the conversion is exact.
        scaled as u32
    }
}

#[derive(Debug, Default)]
struct RenderCache {
    chips: std::cell::RefCell<Option<(u64, u16, Vec<Span<'static>>)>>,
    panel: std::cell::RefCell<Option<(u64, u16, Vec<Line<'static>>)>>,
    /// The band last drawn, with the anchors in order and the width it was
    /// drawn for: a keystroke that leaves both alone draws it again unchanged.
    band: std::cell::RefCell<Option<(Vec<char>, u16, Vec<Line<'static>>)>>,
}

impl Clone for RenderCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// The images the draft carries, and every image it has carried.
#[derive(Debug, Clone, Default)]
pub struct Attachments {
    /// The images the draft carries, in the order they were added.
    draft: Vec<u32>,
    /// Every image pasted in this client, by number.
    store: BTreeMap<u32, Image>,
    /// The number the last image took.
    last: u32,
    /// Every long paste made into a text attachment, by id.
    texts: BTreeMap<u32, String>,
    /// Monotonic revision bumped whenever `draft` changes.
    revision: u64,
    /// Per-frame caches for `chip_spans` and `panel_lines`.
    cache: RenderCache,
}

impl Attachments {
    /// Whether the draft carries a block.
    pub fn is_empty(&self) -> bool {
        self.draft.is_empty()
    }

    /// Add an image to the draft and answer its number.
    pub fn add_image(&mut self, image: Image) -> u32 {
        self.last += 1;
        self.store.insert(self.last, image);
        self.draft.push(self.last);
        self.revision = self.revision.wrapping_add(1);
        self.last
    }

    /// The image numbers the draft carries.
    pub fn draft_images(&self) -> &[u32] {
        &self.draft
    }

    /// Take the newest image off the draft.
    pub fn pop(&mut self) -> bool {
        if self.draft.pop().is_some() {
            self.revision = self.revision.wrapping_add(1);
            return true;
        }
        false
    }

    /// Drop every block from the draft; the images stay in the store.
    pub fn clear(&mut self) {
        if !self.draft.is_empty() {
            self.draft.clear();
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// The line to send for `text`, the blocks written into it, and the draft
    /// emptied of them.
    ///
    /// The skills the draft invokes, taken out of its text, lead the line as
    /// `/skill:<name>` addresses in the order they were typed, because the
    /// harness reads a skill from the start of the line only. Each image then
    /// becomes an `[Image #N]` marker ahead of the text.
    pub fn compose(&mut self, skills: &[String], text: &str) -> String {
        let mut parts: Vec<String> = skills.iter().map(|skill| format!("/skill:{skill}")).collect();
        parts.extend(self.draft.iter().map(|id| format!("[Image #{id}]")));
        let typed = text.trim();
        if !typed.is_empty() {
            parts.push(typed.to_string());
        }
        self.clear();
        parts.join(" ")
    }

    /// The images the markers in `text` name, as `(media type, base64)`, each
    /// once and in the order they are named.
    pub fn images_for(&self, text: &str) -> Vec<(String, String)> {
        let mut named: Vec<u32> = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find("[Image #") {
            rest = &rest[at + "[Image #".len()..];
            let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
            let digits = &rest[..digit_len];
            rest = &rest[digit_len..];
            if rest.starts_with(']')
                && let Ok(id) = digits.parse::<u32>()
                && !named.contains(&id)
            {
                named.push(id);
            }
        }
        named
            .iter()
            .filter_map(|id| self.store.get(id))
            .map(|image| (image.media_type.clone(), image.data.clone()))
            .collect()
    }

    /// The image blocks drawn before the draft's first line, a space after
    /// each, cut to at most `room` cells.
    pub fn chip_spans(&self, room: u16) -> Vec<Span<'static>> {
        if self.is_empty() || room == 0 {
            return Vec::new();
        }
        if let Some((rev, cached_room, spans)) = self.cache.chips.borrow().as_ref()
            && *rev == self.revision
            && *cached_room == room
        {
            return spans.clone();
        }
        let mut spans = Vec::with_capacity(self.draft.len() * 3);
        let image_style = Style::default().fg(IMAGE_COLOR).add_modifier(Modifier::BOLD);
        for id in &self.draft {
            spans.push(Span::raw("📷 "));
            spans.push(Span::styled(format!("#{id}"), image_style));
            spans.push(Span::raw(" "));
        }
        let mut left = room;
        let mut kept = Vec::with_capacity(spans.len());
        for span in spans {
            let width = Self::cells(std::slice::from_ref(&span));
            if width <= left {
                left -= width;
                kept.push(span);
                continue;
            }
            if left > 0 {
                kept.push(Span::styled(crate::input::clip_cells(&span.content, left), span.style));
            }
            break;
        }
        *self.cache.chips.borrow_mut() = Some((self.revision, room, kept.clone()));
        kept
    }

    /// The cells `spans` take.
    pub fn cells(spans: &[Span<'_>]) -> u16 {
        let cells: usize = spans.iter().map(|span| span.content.width()).sum();
        u16::try_from(cells).unwrap_or(u16::MAX)
    }

    /// Rows the thumbnail panel takes: none without images.
    pub fn panel_rows(&self) -> u16 {
        if self.draft.is_empty() { 0 } else { PANEL_ROWS }
    }

    /// The thumbnail cards of the draft's images, side by side, as many as fit
    /// `width` cells.
    pub fn panel_lines(&self, width: u16) -> Vec<Line<'static>> {
        if self.draft.is_empty() {
            return Vec::new();
        }
        if let Some((rev, cached_width, lines)) = self.cache.panel.borrow().as_ref()
            && *rev == self.revision
            && *cached_width == width
        {
            return lines.clone();
        }
        let fits = (usize::from(width) + CARD_GAP) / (CARD_WIDTH + CARD_GAP);
        let shown: Vec<(u32, &Image)> = self
            .draft
            .iter()
            .filter_map(|id| self.store.get(id).map(|image| (*id, image)))
            .take(fits)
            .collect();
        let mut lines: Vec<Vec<Span<'static>>> = vec![Vec::new(); usize::from(PANEL_ROWS)];
        for (index, (id, image)) in shown.iter().enumerate() {
            let color = CARD_COLORS[(*id as usize).saturating_sub(1) % CARD_COLORS.len()];
            let edge = Style::default().fg(color);
            if index > 0 {
                const GAP_PAD: &str = const {
                    assert!(CARD_GAP == 2);
                    "  "
                };
                for line in &mut lines {
                    line.push(Span::raw(GAP_PAD));
                }
            }
            lines[0].extend(rule("╭", "╮", &format!("📷 #{id}"), edge));
            let size = format!("{}x{}", image.width, image.height);
            lines[usize::from(PANEL_ROWS) - 1].extend(rule("╰", "╯", &size, edge));
            let left = (THUMB_COLS - image.cols) / 2;
            let top = (THUMB_ROWS * 2 - image.pixel_rows) / 4;
            for row in 0..THUMB_ROWS {
                let line = &mut lines[row as usize + 1];
                line.push(Span::styled("│", edge));
                for column in 0..THUMB_COLS {
                    let x = column.wrapping_sub(left);
                    let y = (row.wrapping_sub(top)).wrapping_mul(2);
                    let upper = image.pixel(x, y);
                    let lower = image.pixel(x, y.wrapping_add(1));
                    line.push(match (upper, lower) {
                        (Some(upper), Some(lower)) => Span::styled("▀", Style::default().fg(upper).bg(lower)),
                        (Some(upper), None) => Span::styled("▀", Style::default().fg(upper)),
                        (None, Some(lower)) => Span::styled("▄", Style::default().fg(lower)),
                        (None, None) => Span::raw(" "),
                    });
                }
                line.push(Span::styled("│", edge));
            }
        }
        let built: Vec<Line<'static>> = lines.into_iter().map(Line::from).collect();
        *self.cache.panel.borrow_mut() = Some((self.revision, width, built.clone()));
        built
    }
}

impl Attachments {
    /// Keep `image` and answer the anchor that puts it in a draft, or `None`
    /// once this client has made as many images as an anchor can name.
    pub fn attach_image(&mut self, image: Image) -> Option<char> {
        let id = self.last + 1;
        let anchor = crate::anchor::char_for(crate::anchor::Kind::Image, id)?;
        self.last = id;
        self.store.insert(id, image);
        Some(anchor)
    }

    /// Keep a long paste and answer the anchor that puts it in a draft.
    pub fn attach_text(&mut self, text: String) -> Option<char> {
        let id = self.texts.last_key_value().map_or(0, |(id, _)| *id) + 1;
        let anchor = crate::anchor::char_for(crate::anchor::Kind::Text, id)?;
        self.texts.insert(id, text);
        Some(anchor)
    }

    /// The image ids `text` names, known to the store, ascending: the k-th is
    /// the image its message calls `[Image #k]`.
    fn images_in(&self, text: &str) -> Vec<u32> {
        let mut ids: Vec<u32> = text
            .chars()
            .filter_map(|character| match crate::anchor::decode(character) {
                Some((crate::anchor::Kind::Image, id)) if self.store.contains_key(&id) => Some(id),
                _ => None,
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// `text` with each anchor the store knows replaced by `write`, which
    /// gets the image's number among `text`'s images, or the pasted text.
    fn resolve<'a>(&self, text: &'a str, write: impl Fn(Resolved<'_>) -> Cow<'_, str>) -> Cow<'a, str> {
        if !crate::anchor::contains(text) {
            return Cow::Borrowed(text);
        }
        let images = self.images_in(text);
        let mut out = String::with_capacity(text.len());
        for character in text.chars() {
            let resolved = match crate::anchor::decode(character) {
                Some((crate::anchor::Kind::Image, id)) => {
                    images.binary_search(&id).ok().map(|at| Resolved::Image(at + 1))
                }
                Some((crate::anchor::Kind::Text, id)) => self.texts.get(&id).map(|pasted| Resolved::Text(pasted)),
                None => None,
            };
            match resolved {
                Some(resolved) => out.push_str(&write(resolved)),
                None => out.push(character),
            }
        }
        Cow::Owned(out)
    }

    /// The message a draft line sends and the images it carries.
    ///
    /// Each image anchor becomes `[Image #k]` where it sat, `k` counting the
    /// message's images in the order they were added, and the images follow in
    /// that order; each text anchor becomes its text. An anchor the store does
    /// not know stays as it is: only this client makes anchors, so one it never
    /// made is somebody else's character.
    pub fn outgoing(&self, text: &str) -> (String, Vec<(String, String)>) {
        let line = self.resolve(text, |resolved| match resolved {
            Resolved::Image(number) => Cow::Owned(format!("[Image #{number}]")),
            Resolved::Text(pasted) => Cow::Borrowed(pasted),
        });
        let images = self
            .images_in(text)
            .iter()
            .filter_map(|id| self.store.get(id))
            .map(|image| (image.media_type.clone(), image.data.clone()))
            .collect();
        (line.into_owned(), images)
    }

    /// `text` with each text attachment written out and the images kept as
    /// anchors: the line a send resolves, before it reaches the commands.
    pub fn expand_texts<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if !text
            .chars()
            .any(|character| matches!(crate::anchor::decode(character), Some((crate::anchor::Kind::Text, _))))
        {
            return Cow::Borrowed(text);
        }
        let mut out = String::with_capacity(text.len());
        for character in text.chars() {
            match crate::anchor::decode(character) {
                Some((crate::anchor::Kind::Text, id)) if let Some(pasted) = self.texts.get(&id) => out.push_str(pasted),
                _ => out.push(character),
            }
        }
        Cow::Owned(out)
    }

    /// `text` as a copy to another program reads it: a text attachment is its
    /// text and an image nothing, as omp copies a draft.
    pub fn plain<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.resolve(text, |resolved| match resolved {
            Resolved::Image(_) => Cow::Borrowed(""),
            Resolved::Text(pasted) => Cow::Borrowed(pasted),
        })
    }

    /// `text` for the external editor: an image as its `[Image #N]` marker, a
    /// text attachment as its text, which the editor can change.
    pub fn to_editor<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.resolve(text, |resolved| match resolved {
            Resolved::Image(number) => Cow::Owned(format!("[Image #{number}]")),
            Resolved::Text(pasted) => Cow::Borrowed(pasted),
        })
    }

    /// What the external editor gave back for a draft that was `original`:
    /// each `[Image #N]` naming one of `original`'s images is that image's
    /// anchor again, and nothing else can be one.
    pub fn from_editor(&self, edited: &str, original: &str) -> String {
        let edited = crate::anchor::strip(edited);
        let images = self.images_in(original);
        let mut out = String::with_capacity(edited.len());
        let mut rest: &str = &edited;
        while let Some(at) = rest.find("[Image #") {
            out.push_str(&rest[..at]);
            let after = &rest[at + "[Image #".len()..];
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let anchor = after[digits..]
                .starts_with(']')
                .then(|| after[..digits].parse::<usize>().ok())
                .flatten()
                .and_then(|number| images.get(number.checked_sub(1)?))
                .and_then(|id| crate::anchor::char_for(crate::anchor::Kind::Image, *id));
            match anchor {
                Some(anchor) => {
                    out.push(anchor);
                    rest = &after[digits + 1..];
                }
                None => {
                    out.push_str("[Image #");
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// Rows the attachment band takes over a draft with `numbers`: none when
    /// the draft holds no attachment or `width` has no room for one card.
    pub fn band_rows(&self, numbers: &crate::anchor::Numbers, width: u16) -> u16 {
        if numbers.is_empty() || usize::from(width) < CARD_WIDTH {
            0
        } else {
            BAND_ROWS
        }
    }

    /// The attachment band: a blank row, then one card per attachment of the
    /// draft in the order the draft holds them, as many as fit `width`.
    pub fn band_lines(&self, numbers: &crate::anchor::Numbers, width: u16) -> Vec<Line<'static>> {
        if self.band_rows(numbers, width) == 0 {
            return Vec::new();
        }
        if let Some((order, cached_width, lines)) = self.cache.band.borrow().as_ref()
            && order.as_slice() == numbers.order()
            && *cached_width == width
        {
            return lines.clone();
        }
        let fits = (usize::from(width) + CARD_GAP) / (CARD_WIDTH + CARD_GAP);
        let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new(); usize::from(BAND_ROWS)];
        let mut drawn = 0;
        for anchor in numbers.order() {
            if drawn == fits {
                break;
            }
            let Some(card) = self.card(numbers, *anchor) else {
                continue;
            };
            for (row, spans) in rows[1..].iter_mut().zip(card) {
                if drawn > 0 {
                    row.push(Span::raw("  "));
                }
                row.extend(spans);
            }
            drawn += 1;
        }
        let built: Vec<Line<'static>> = rows.into_iter().map(Line::from).collect();
        *self.cache.band.borrow_mut() = Some((numbers.order().to_vec(), width, built.clone()));
        built
    }

    /// The six rows of one attachment's card, when the store holds it.
    fn card(&self, numbers: &crate::anchor::Numbers, anchor: char) -> Option<Vec<Vec<Span<'static>>>> {
        let (kind, number) = numbers.number(anchor)?;
        let (_, id) = crate::anchor::decode(anchor)?;
        let edge = Style::default().fg(crate::anchor::color(kind, number));
        let side = Span::styled("│", edge);
        let (interior, caption) = match kind {
            crate::anchor::Kind::Image => {
                let image = self.store.get(&id)?;
                (picture_rows(image), format!("{}x{}", image.width, image.height))
            }
            crate::anchor::Kind::Text => {
                let pasted = self.texts.get(&id)?;
                (text_rows(pasted), text_caption(pasted))
            }
        };
        let mut rows = Vec::with_capacity(usize::from(PANEL_ROWS));
        rows.push(rule("╭", "╮", &crate::anchor::label(kind, number), edge));
        for row in interior {
            let mut spans = Vec::with_capacity(row.len() + 2);
            spans.push(side.clone());
            spans.extend(row);
            spans.push(side.clone());
            rows.push(spans);
        }
        rows.push(rule("╰", "╯", &caption, edge));
        Some(rows)
    }
}

/// What one anchor of a text resolves to.
enum Resolved<'a> {
    /// An image, by its number among the text's images.
    Image(usize),
    /// A text attachment's text.
    Text(&'a str),
}

/// The picture of an image card: `THUMB_ROWS` rows of `THUMB_COLS` cells, two
/// pixels a cell, centred.
fn picture_rows(image: &Image) -> Vec<Vec<Span<'static>>> {
    let left = (THUMB_COLS - image.cols) / 2;
    let top = (THUMB_ROWS * 2 - image.pixel_rows) / 4;
    (0..THUMB_ROWS)
        .map(|row| {
            (0..THUMB_COLS)
                .map(|column| {
                    let x = column.wrapping_sub(left);
                    let y = (row.wrapping_sub(top)).wrapping_mul(2);
                    let upper = image.pixel(x, y);
                    let lower = image.pixel(x, y.wrapping_add(1));
                    match (upper, lower) {
                        (Some(upper), Some(lower)) => Span::styled("▀", Style::default().fg(upper).bg(lower)),
                        (Some(upper), None) => Span::styled("▀", Style::default().fg(upper)),
                        (None, Some(lower)) => Span::styled("▄", Style::default().fg(lower)),
                        (None, None) => Span::raw(" "),
                    }
                })
                .collect()
        })
        .collect()
}

/// The inside of a text card: the paste's first lines, dimmed, each cut or
/// padded to the card's width.
fn text_rows(pasted: &str) -> Vec<Vec<Span<'static>>> {
    let dim = Style::default().add_modifier(Modifier::DIM);
    let mut lines = pasted.split('\n');
    (0..THUMB_ROWS)
        .map(|_| {
            let line = lines.next().unwrap_or("").replace('\t', "    ");
            let shown = crate::input::clip_cells(&line, THUMB_COLS as u16);
            let pad = (THUMB_COLS as usize).saturating_sub(shown.width());
            vec![Span::styled(format!("{shown}{}", " ".repeat(pad)), dim)]
        })
        .collect()
}

/// A text card's caption: how many lines it has, or how long its one line is.
fn text_caption(pasted: &str) -> String {
    let lines = pasted.split('\n').count();
    if lines > 1 {
        format!("+{lines} lines")
    } else {
        format!("{} chars", pasted.chars().count())
    }
}

/// Whether a paste is long enough to become a text attachment rather than
/// characters of the draft: more than ten lines or a thousand characters, as
/// in omp.
pub fn collapses(text: &str) -> bool {
    text.split('\n').count() > PASTE_MAX_LINES || text.chars().count() > PASTE_MAX_CHARS
}

/// The image files a paste names, when every path it holds is one.
///
/// Terminals drop several files as their paths separated by spaces, each one
/// quoted or escaped; a single path whose spaces were not escaped (a macOS
/// screenshot) is read as the whole text. Anything else is no paths, and the
/// paste is text.
pub fn image_paths(text: &str) -> Option<Vec<PathBuf>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(segments) = path_segments(trimmed) {
        let paths: Vec<PathBuf> = segments.iter().map(|segment| pasted_path(segment)).collect();
        if paths.iter().all(|path| is_image_file(path)) {
            return Some(paths);
        }
    }
    if trimmed.contains('\n') {
        return None;
    }
    let whole = pasted_path(trimmed);
    is_image_file(&whole).then(|| vec![whole])
}

/// A paste split where a shell would split it: at whitespace outside quotes
/// and not escaped. `None` when a quote or an escape is left open.
fn path_segments(text: &str) -> Option<Vec<String>> {
    let mut segments = Vec::new();
    let mut segment = String::new();
    let mut quote = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match (quote, character) {
            (_, '\\') => {
                segment.push(character);
                segment.push(characters.next()?);
            }
            (Some(open), _) if character == open => {
                segment.push(character);
                quote = None;
            }
            (Some(_), _) => segment.push(character),
            (None, '"' | '\'') => {
                segment.push(character);
                quote = Some(character);
            }
            (None, _) if character.is_whitespace() => {
                if !segment.is_empty() {
                    segments.push(std::mem::take(&mut segment));
                }
            }
            (None, _) => segment.push(character),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !segment.is_empty() {
        segments.push(segment);
    }
    Some(segments)
}

/// The file one pasted path names: quotes, a `file://` scheme, `%20` and the
/// backslashes a shell-escaped drop adds come off. Only a backslash before a
/// character a shell would read specially is an escape; any other one is a
/// Windows path separator and stays.
fn pasted_path(text: &str) -> PathBuf {
    let unquoted = text
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .or_else(|| text.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')))
        .unwrap_or(text);
    let unquoted = unquoted.strip_prefix("file://").unwrap_or(unquoted);
    let mut path = String::with_capacity(unquoted.len());
    let mut characters = unquoted.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\\'
            && let Some(&escaped) = characters.peek()
            && SHELL_ESCAPED.contains(escaped)
        {
            path.push(escaped);
            characters.next();
        } else {
            path.push(character);
        }
    }
    PathBuf::from(path.replace("%20", " "))
}

/// Whether `path` is an existing file with an image extension the client reads.
fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| IMAGE_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
        && path.is_file()
}

/// Static horizontal rule characters (`CARD_WIDTH - 2 == 20` max).
const CARD_RULE_BAR: &str = "────────────────────";

/// A card's top or bottom border with `label` in its middle.
fn rule(open: &'static str, close: &'static str, label: &str, edge: Style) -> Vec<Span<'static>> {
    let inner = CARD_WIDTH - 2;
    let label_cells = label.width() + 2;
    let fill = inner.saturating_sub(label_cells);
    let before = fill / 2;
    let after = fill - before;
    vec![
        Span::styled(format!("{open}{}", &CARD_RULE_BAR[..before * '─'.len_utf8()]), edge),
        Span::styled(format!(" {label} "), edge.add_modifier(Modifier::BOLD)),
        Span::styled(format!("{}{close}", &CARD_RULE_BAR[..after * '─'.len_utf8()]), edge),
    ]
}

/// The image file a paste names, when the pasted text is one path to one.
///
/// A file dropped onto a terminal arrives as its path: quoted, escaped with
/// backslashes, or as a `file://` URL depending on the terminal. Only a
/// backslash before a character a shell would read specially is an escape;
/// any other one is a Windows path separator and stays.
pub fn image_path(text: &str) -> Option<PathBuf> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .or_else(|| trimmed.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')))
        .unwrap_or(trimmed);
    let unquoted = unquoted.strip_prefix("file://").unwrap_or(unquoted);
    let has_image_ext = Path::new(unquoted)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| IMAGE_EXTENSIONS.iter().any(|cand| ext.eq_ignore_ascii_case(cand)));
    if !has_image_ext {
        return None;
    }
    let mut path = String::with_capacity(unquoted.len());
    let mut characters = unquoted.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\\'
            && let Some(&escaped) = characters.peek()
            && SHELL_ESCAPED.contains(escaped)
        {
            path.push(escaped);
            characters.next();
        } else {
            path.push(character);
        }
    }
    let path = if path.contains("%20") {
        PathBuf::from(path.replace("%20", " "))
    } else {
        PathBuf::from(path)
    };
    path.is_file().then_some(path)
}

/// Characters a shell-escaped drop puts a backslash before. A backslash itself
/// is left out, so `\\server\share` and `C:\dir` keep every separator.
const SHELL_ESCAPED: &str = " '\"()[]{}&;$!*?#~=%<>|`,";

/// Read an image file for the draft.
pub fn read_image_file(path: &Path) -> Result<Image, ImageError> {
    let bytes = std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Image::from_bytes(bytes)
}

/// The image on the system clipboard, as PNG bytes.
///
/// The terminal passes text through a paste and never an image, so the client
/// asks the platform's clipboard tool directly.
pub fn clipboard_image() -> Result<Vec<u8>, ImageError> {
    // Chosen at run time rather than by `cfg`: the client keeps no
    // platform-specific lines, and each branch only starts a program.
    match std::env::consts::OS {
        "macos" => {
            let output = std::process::Command::new("osascript")
                .args(["-e", "get the clipboard as «class PNGf»"])
                .output()
                .map_err(|error| format!("cannot run osascript: {error}"))?;
            if !output.status.success() {
                return Err("there is no image on the clipboard".into());
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let hex = text
                .split_once("«data PNGf")
                .and_then(|(_, rest)| rest.split_once('»'))
                .map(|(hex, _)| hex)
                .ok_or(ImageError::from("there is no image on the clipboard"))?;
            decode_hex(hex.trim())
        }
        "windows" => Err("pasting an image from the clipboard is not supported here; drop the file instead".into()),
        _ => {
            for (program, arguments) in [
                ("wl-paste", &["--no-newline", "--type", "image/png"][..]),
                (
                    "xclip",
                    &["-selection", "clipboard", "-target", "image/png", "-out"][..],
                ),
            ] {
                if let Ok(output) = std::process::Command::new(program).args(arguments).output()
                    && output.status.success()
                    && !output.stdout.is_empty()
                {
                    return Ok(output.stdout);
                }
            }
            Err("there is no image on the clipboard (wl-paste or xclip reads it)".into())
        }
    }
}

/// Bytes from the hexadecimal text `osascript` prints for clipboard data.
fn decode_hex(hex: &str) -> Result<Vec<u8>, ImageError> {
    if !hex.len().is_multiple_of(2) {
        return Err("the clipboard image is malformed".into());
    }
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).map_err(|_| "the clipboard image is malformed".into()))
        .collect()
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;
