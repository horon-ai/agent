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

use crate::theme::depth::{self, ColorDepth};
use crate::theme::{Symbols, Theme};

/// Columns of image inside one thumbnail card, the inside of omp's 12×4 card.
const THUMB_COLS: u32 = 12;
/// Rows of image inside one thumbnail card; each row is two pixels.
const THUMB_ROWS: u32 = 4;
/// Cells one card takes: the image and a side on each edge.
const CARD_WIDTH: usize = THUMB_COLS as usize + 2;
/// Blank cells between two cards.
const CARD_GAP: usize = 2;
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
/// Largest raw image file read from disk before decoding (50 MiB).
const MAX_IMAGE_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Extensions a pasted path is read as an image for.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg"];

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

/// The band a frame drew, with what it was drawn from: the anchors in order,
/// the width, the glyph preset and the theme the chips are coloured by.
type DrawnBand = (
    Vec<char>,
    u16,
    Symbols,
    horon_agent_tool_types::Language,
    Box<Theme>,
    Vec<Line<'static>>,
);

#[derive(Debug, Default)]
struct RenderCache {
    /// The band last drawn, with the anchors in order and the width and glyphs
    /// it was drawn for: a keystroke that leaves all three alone draws it again
    /// unchanged.
    band: std::cell::RefCell<Option<DrawnBand>>,
}

impl Clone for RenderCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Every attachment this client made, by id.
#[derive(Debug, Clone, Default)]
pub struct Attachments {
    /// Every image pasted in this client, by id.
    store: BTreeMap<u32, Image>,
    /// The id the last image took.
    last: u32,
    /// Every long paste made into a text attachment, by id.
    texts: BTreeMap<u32, String>,
    /// The band last drawn.
    cache: RenderCache,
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
                Some((crate::anchor::Kind::Image, id)) => match images.binary_search(&id) {
                    Ok(at) => Some(Resolved::Image(at + 1)),
                    Err(_) => None,
                },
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
        // The model reads the line the external editor shows.
        let line = self.to_editor(text);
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
    /// `None` when `text` holds no text attachment, so it is sent as it is.
    pub fn expand_texts(&self, text: &str) -> Option<String> {
        if !text
            .chars()
            .any(|character| matches!(crate::anchor::decode(character), Some((crate::anchor::Kind::Text, _))))
        {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        for character in text.chars() {
            match crate::anchor::decode(character) {
                Some((crate::anchor::Kind::Text, id)) if let Some(pasted) = self.texts.get(&id) => out.push_str(pasted),
                _ => out.push(character),
            }
        }
        Some(out)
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
            let marker = crate::anchor::marker_number(after);
            let anchor = marker
                .and_then(|(number, _)| images.get(number.checked_sub(1)?))
                .and_then(|id| crate::anchor::char_for(crate::anchor::Kind::Image, *id));
            match (anchor, marker) {
                (Some(anchor), Some((_, taken))) => {
                    out.push(anchor);
                    rest = &after[taken..];
                }
                _ => {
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
    pub fn band_lines(
        &self,
        numbers: &crate::anchor::Numbers,
        width: u16,
        symbols: Symbols,
        theme: &Theme,
        language: horon_agent_tool_types::Language,
    ) -> Vec<Line<'static>> {
        if self.band_rows(numbers, width) == 0 {
            return Vec::new();
        }
        if let Some((order, cached_width, cached_symbols, cached_lang, cached_theme, lines)) =
            self.cache.band.borrow().as_ref()
            && order.as_slice() == numbers.order()
            && *cached_width == width
            && *cached_symbols == symbols
            && *cached_lang == language
            && **cached_theme == *theme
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
            let Some(card) = self.card(numbers, *anchor, &symbols, theme, language) else {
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
        *self.cache.band.borrow_mut() = Some((
            numbers.order().to_vec(),
            width,
            symbols,
            language,
            Box::new(theme.clone()),
            built.clone(),
        ));
        built
    }

    /// The six rows of one attachment's card, when the store holds it.
    fn card(
        &self,
        numbers: &crate::anchor::Numbers,
        anchor: char,
        symbols: &Symbols,
        theme: &Theme,
        language: horon_agent_tool_types::Language,
    ) -> Option<Vec<Vec<Span<'static>>>> {
        let (kind, number) = numbers.number(anchor)?;
        let (_, id) = crate::anchor::decode(anchor)?;
        let edge = Style::default().fg(crate::anchor::color_in(kind, number, theme));
        let border = symbols.border;
        let side = Span::styled(border.vertical, edge);
        let (interior, caption) = match kind {
            crate::anchor::Kind::Image => {
                let image = self.store.get(&id)?;
                (
                    picture_rows(image, theme.depth),
                    format!("{}x{}", image.width, image.height),
                )
            }
            crate::anchor::Kind::Text => {
                let pasted = self.texts.get(&id)?;
                (text_rows(pasted), text_caption(pasted, language))
            }
        };
        let mut rows = Vec::with_capacity(THUMB_ROWS as usize + 2);
        rows.push(rule(
            [border.top_left, border.top_right],
            border.horizontal,
            &crate::anchor::label_in(kind, number, symbols),
            edge,
        ));
        for row in interior {
            let mut spans = Vec::with_capacity(row.len() + 2);
            spans.push(side.clone());
            spans.extend(row);
            spans.push(side.clone());
            rows.push(spans);
        }
        rows.push(rule(
            [border.bottom_left, border.bottom_right],
            border.horizontal,
            &caption,
            edge,
        ));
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
/// pixels a cell, centred, adapted to the terminal's active colour depth.
fn picture_rows(image: &Image, color_depth: ColorDepth) -> Vec<Vec<Span<'static>>> {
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
                    if color_depth == ColorDepth::None {
                        return monochrome_cell(upper, lower);
                    }
                    let upper = upper.map(|color| adapt_pixel(color, color_depth));
                    let lower = lower.map(|color| adapt_pixel(color, color_depth));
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

/// Bring one RGB thumbnail pixel down to `color_depth` so `256` and `16`
/// modes never emit 24-bit colour escapes.
fn adapt_pixel(color: Color, color_depth: ColorDepth) -> Color {
    match color_depth {
        ColorDepth::TrueColor => color,
        ColorDepth::Ansi256 => depth::nearest_256(color),
        ColorDepth::Ansi16 => depth::nearest_16(color),
        ColorDepth::None => Color::Reset,
    }
}

/// Plain-ASCII luminance cell used when colour output is disabled (`none` /
/// `NO_COLOR` / `TERM=dumb`), emitting zero colour attributes.
fn monochrome_cell(upper: Option<Color>, lower: Option<Color>) -> Span<'static> {
    const RAMP: [&str; 10] = [" ", ".", ":", "-", "=", "+", "*", "#", "%", "@"];
    let luma = |color: Color| -> u32 {
        match color {
            Color::Rgb(r, g, b) => (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000,
            _ => 0,
        }
    };
    let average = match (upper, lower) {
        (Some(u), Some(l)) => (luma(u) + luma(l)) / 2,
        (Some(c), None) | (None, Some(c)) => luma(c),
        (None, None) => return Span::raw(" "),
    };
    let index = ((average * (RAMP.len() as u32 - 1) + 127) / 255) as usize;
    Span::raw(RAMP[index.min(RAMP.len() - 1)])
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
fn text_caption(pasted: &str, language: horon_agent_tool_types::Language) -> String {
    let lines = pasted.split('\n').count();
    if lines > 1 {
        crate::i18n::notice(language, crate::i18n::NoticeKey::PasteMoreLines).replace("{n}", &lines.to_string())
    } else {
        crate::i18n::notice(language, crate::i18n::NoticeKey::PasteChars)
            .replace("{n}", &pasted.chars().count().to_string())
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

/// The file one pasted path names: quotes, a `file://` (or `file://localhost`)
/// scheme, percent-encoded UTF-8 bytes from file URIs, and the backslashes a
/// shell-escaped drop adds come off. Only a backslash before a character a shell
/// would read specially is an escape; any other one is a Windows path separator
/// and stays.
fn pasted_path(text: &str) -> PathBuf {
    let unquoted = text
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .or_else(|| text.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')))
        .unwrap_or(text);
    if let Some(uri_rest) = unquoted.strip_prefix("file://") {
        let uri_path = uri_rest
            .strip_prefix("localhost")
            .filter(|after| after.starts_with('/'))
            .unwrap_or(uri_rest);
        let path = percent_decode_utf8(uri_path);
        // `file:///C:/…` names the drive after the slash that opens every path.
        let has_drive = path.as_bytes().get(2) == Some(&b':') && std::path::MAIN_SEPARATOR == '\\';
        return PathBuf::from(path.strip_prefix('/').filter(|_| has_drive).unwrap_or(&path));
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
    PathBuf::from(path.replace("%20", " "))
}

/// Decode valid `%XX` UTF-8 byte sequences in a `file://` URI path, leaving
/// stray `%` or non-UTF-8 runs unchanged.
fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut pending = Vec::new();
    let mut i = 0;
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            match std::str::from_utf8(pending) {
                Ok(text) => out.push_str(text),
                Err(_) => {
                    for &byte in pending.iter() {
                        out.push_str(&format!("%{byte:02X}"));
                    }
                }
            }
            pending.clear();
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            pending.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        flush(&mut pending, &mut out);
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut pending, &mut out);
    out
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Whether `path` is an existing file with an image extension the client reads.
fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| IMAGE_EXTENSIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
        && path.is_file()
}

/// A card's top or bottom border with `label` in its middle: `corners` are the
/// open and the close, `line` the glyph between them.
fn rule(corners: [&'static str; 2], line: &str, label: &str, edge: Style) -> Vec<Span<'static>> {
    let [open, close] = corners;
    let inner = CARD_WIDTH - 2;
    let clipped = crate::input::clip_cells(label, (inner.saturating_sub(2)) as u16);
    let label_cells = clipped.width() + 2;
    let fill = inner.saturating_sub(label_cells);
    let before = fill / 2;
    let after = fill - before;
    vec![
        Span::styled(format!("{open}{}", line.repeat(before)), edge),
        Span::styled(format!(" {clipped} "), edge.add_modifier(Modifier::BOLD)),
        Span::styled(format!("{}{close}", line.repeat(after)), edge),
    ]
}

/// Characters a shell-escaped drop puts a backslash before. A backslash itself
/// is left out, so `\\server\share` and `C:\dir` keep every separator.
const SHELL_ESCAPED: &str = " '\"()[]{}&;$!*?#~=%<>|`,";

/// Read an image file for the draft, refusing non-regular files (such as FIFOs)
/// and oversized files before loading bytes into memory.
pub fn read_image_file(path: &Path) -> Result<Image, ImageError> {
    let meta = std::fs::metadata(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("cannot read {}: not a regular file", path.display()).into());
    }
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(format!(
            "cannot read {}: image file exceeds {} MiB limit",
            path.display(),
            MAX_IMAGE_FILE_BYTES / (1024 * 1024)
        )
        .into());
    }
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
