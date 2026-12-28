//! Normalize image bytes into a format every vision provider accepts.
//!
//! Anthropic, OpenAI and Gemini all accept `image/png`, `image/jpeg`,
//! `image/gif` and `image/webp`. Anything else (BMP, ICO, TIFF, HEIC, ...)
//! is rejected with a 400. Once such a block is persisted in a session it is
//! replayed on every later request, so a single unsupported image used to brick
//! the whole conversation (#1712).
//!
//! Every place that turns bytes into an image block (the `read` tool,
//! drag-and-drop paste, generated images) and the outbound request chokepoint
//! route through [`normalize_image_bytes`]. The format is detected from magic
//! bytes, never from the file extension. Decodable non-provider formats are
//! re-encoded to PNG. Everything else is refused with a human-readable reason
//! so callers can fall back to text.

/// Media types every vision-capable provider horon-agent talks to accepts.
pub const PROVIDER_IMAGE_MEDIA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// True when `media_type` is one of [`PROVIDER_IMAGE_MEDIA_TYPES`].
pub fn is_provider_media_type(media_type: &str) -> bool {
    PROVIDER_IMAGE_MEDIA_TYPES
        .iter()
        .any(|accepted| accepted.eq_ignore_ascii_case(media_type))
}

/// Detect a provider-accepted media type from the leading magic bytes.
/// Returns `None` for every other format.
pub fn sniff_provider_media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Name of a recognised non-provider image format, for conversion and for
/// user-facing explanations.
fn sniff_other_format(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 2 && &bytes[0..2] == b"BM" {
        return Some("BMP");
    }
    if bytes.len() >= 4 && bytes[0..4] == [0, 0, 1, 0] {
        return Some("ICO");
    }
    if bytes.len() >= 4 && (&bytes[0..4] == b"II*\0" || &bytes[0..4] == b"MM\0*") {
        return Some("TIFF");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"avif" || brand == b"avis" {
            return Some("AVIF");
        }
        if [b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1"]
            .iter()
            .any(|b| brand == *b)
        {
            return Some("HEIC");
        }
    }
    let head = &bytes[..bytes.len().min(256)];
    let head = String::from_utf8_lossy(head);
    let head = head.trim_start_matches('\u{feff}').trim_start();
    if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
        return Some("SVG");
    }
    None
}

/// Whether `head` starts a picture, in a format the model reads or not. SVG is
/// text, and BMP/ICO headers are checked beyond their short leading bytes so
/// arbitrary text or binary streams are not misclassified as pictures.
pub fn is_picture(head: &[u8]) -> bool {
    sniff_provider_media_type(head).is_some()
        || match sniff_other_format(head) {
            Some("SVG") | None => false,
            Some("BMP") => {
                head.len() >= 18
                    && head[6..10] == [0, 0, 0, 0]
                    && matches!(
                        u32::from_le_bytes([head[14], head[15], head[16], head[17]]),
                        12 | 40 | 52 | 56 | 64 | 108 | 124
                    )
            }
            Some("ICO") => head.len() >= 22 && u16::from_le_bytes([head[4], head[5]]) >= 1,
            Some(_) => true,
        }
}

/// An image ready to be attached to a provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderImage {
    /// One of [`PROVIDER_IMAGE_MEDIA_TYPES`], matching the bytes.
    pub media_type: &'static str,
    pub data: Vec<u8>,
    /// Source format name when the bytes were re-encoded (for example "BMP").
    pub converted_from: Option<&'static str>,
}

/// Turn arbitrary image bytes into a provider-safe image.
///
/// - PNG/JPEG/GIF/WebP pass through untouched, labelled by their magic bytes.
/// - BMP/ICO/TIFF are decoded and re-encoded as PNG.
/// - Anything else (HEIC, AVIF, SVG, corrupt data) returns `Err` with a short
///   explanation suitable for showing to the model or the user.
pub fn normalize_image_bytes(data: Vec<u8>) -> Result<ProviderImage, String> {
    if let Some(media_type) = sniff_provider_media_type(&data) {
        // Magic bytes say the format, not that the image is whole. A PNG whose
        // data chunk fails its checksum passes the sniff and is then refused
        // by the provider ("an image in the conversation could not be
        // processed"), and once stored it rides every later request. PNG and
        // JPEG are decoded here, once per image; GIF and WebP have no decoder
        // in this build and pass on their magic bytes.
        let format = match media_type {
            "image/png" => Some(image::ImageFormat::Png),
            "image/jpeg" => Some(image::ImageFormat::Jpeg),
            _ => None,
        };
        if let Some(format) = format
            && let Err(error) = decode_with_limits(&data, format)
        {
            return Err(undecodable(&error, "the image data is corrupt"));
        }
        return Ok(ProviderImage {
            media_type,
            data,
            converted_from: None,
        });
    }
    let (name, format) = match sniff_other_format(&data) {
        Some("BMP") => ("BMP", image::ImageFormat::Bmp),
        Some("ICO") => ("ICO", image::ImageFormat::Ico),
        Some("TIFF") => ("TIFF", image::ImageFormat::Tiff),
        Some(format) => {
            return Err(format!(
                "{format} is not a format the model can view directly; convert it to PNG or JPEG and read the result"
            ));
        }
        None => return Err("unrecognised or corrupt image data, so it cannot be sent to the model".into()),
    };
    match reencode_png(&data, format) {
        Ok(png) => Ok(ProviderImage {
            media_type: "image/png",
            data: png,
            converted_from: Some(name),
        }),
        Err(error) => Err(undecodable(&error, &format!("{name} data could not be decoded"))),
    }
}

/// Bounds on width, height and decoded pixel buffer so a crafted header cannot
/// force a multi-gigabyte allocation during checksum or conversion decode.
fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    // A 50-megapixel photo from a phone takes 150 MB.
    limits.max_alloc = Some(256 * 1024 * 1024);
    limits
}

fn decode_with_limits(data: &[u8], format: image::ImageFormat) -> image::ImageResult<image::DynamicImage> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(data), format);
    reader.limits(decode_limits());
    reader.decode()
}

/// Why an image isn't sent. One past the limits is whole, only too big.
fn undecodable(error: &image::ImageError, broken: &str) -> String {
    if matches!(error, image::ImageError::Limits(_)) {
        "it has too many pixels. Make a smaller copy, about 2000 pixels wide, and read that".to_string()
    } else {
        format!("{broken} ({error}), so it cannot be sent to the model")
    }
}

/// Width and height as the image's header gives them.
pub fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let u24 = |at: usize| {
        Some(u32::from_le_bytes([
            *data.get(at)?,
            *data.get(at + 1)?,
            *data.get(at + 2)?,
            0,
        ]))
    };
    match sniff_provider_media_type(data) {
        Some("image/gif") => Some((u24(6)? & 0xffff, u24(8)? & 0xffff)),
        // The three kinds of WebP: extended, lossless and lossy.
        Some("image/webp") => match data.get(12..16)? {
            b"VP8X" => Some((u24(24)? + 1, u24(27)? + 1)),
            b"VP8L" => {
                let bits = u32::from_le_bytes(*data.get(21..)?.first_chunk()?);
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            _ => Some((u24(26)? & 0x3fff, u24(28)? & 0x3fff)),
        },
        _ => {
            let reader = image::ImageReader::new(std::io::Cursor::new(data));
            let Ok(reader) = reader.with_guessed_format() else {
                return None;
            };
            let Ok(size) = reader.into_dimensions() else {
                return None;
            };
            Some(size)
        }
    }
}

fn reencode_png(data: &[u8], format: image::ImageFormat) -> image::ImageResult<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    decode_with_limits(data, format)?.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::is_picture;

    #[test]
    fn a_picture_is_told_from_text_by_its_first_bytes() {
        assert!(is_picture(b"\0\0\0\x18ftypheic\0\0\0\0"));
        assert!(is_picture(b"II*\0\x08\0\0\0"));
        let bmp = [b'B', b'M', 0x36, 0, 0, 0, 0, 0, 0, 0, 0x36, 0, 0, 0, 40, 0, 0, 0];
        assert!(is_picture(&bmp));
        let mut ico = [0u8; 22];
        ico[0..6].copy_from_slice(&[0, 0, 1, 0, 1, 0]);
        assert!(is_picture(&ico));
        assert!(!is_picture(b"BMW is a car maker"));
        assert!(!is_picture(b"BM\0not actually a bitmap header"));
        assert!(!is_picture(b"\0\0\x01\0\0\0\x01\xb3"));
        assert!(!is_picture(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"));
    }
}
