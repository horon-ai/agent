//! Files that `read` shows as something else than their text: images, PDFs, and
//! the notice for those it can't show.

#[cfg(feature = "pdf")]
use super::artifacts;
use super::{Selector, ToolOutput};
use anyhow::Result;
use std::path::Path;

/// Whether the first bytes are those of a picture, whatever the file's name.
pub(super) fn is_image(head: &[u8]) -> bool {
    crate::image_normalize::sniff_provider_media_type(head).is_some()
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// Handle reading an image file: return it base64-encoded for model vision.
/// Clients render the attached image themselves. The server never writes
/// terminal escape sequences, since it may have no terminal (daemon, remote).
pub(super) fn handle_image_file(path: &Path, file_path: &str) -> Result<ToolOutput> {
    let data = std::fs::read(path)?;
    let file_size = data.len() as u64;
    let dimensions = crate::image_normalize::dimensions(&data)
        .map_or_else(String::new, |(width, height)| format!("\nDimensions: {width}x{height}"));
    let head = format!("Image: {file_path} ({}){dimensions}\n", format_file_size(file_size));

    const MAX_IMAGE_SIZE: u64 = 20 * 1024 * 1024;
    let output = if file_size <= MAX_IMAGE_SIZE {
        // Detect the format from the bytes and only ever attach a format every
        // provider accepts. A stored BMP/ICO block used to 400 every later
        // request in the session (#1712).
        match crate::image_normalize::normalize_image_bytes(data) {
            Ok(image) => {
                let converted_note = image
                    .converted_from
                    .map(|format| format!("Converted from {format} to PNG. "))
                    .unwrap_or_default();
                let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &image.data);
                ToolOutput::new(format!(
                    "{head}{converted_note}Image sent to model for vision analysis."
                ))
                .with_labeled_image(image.media_type, b64, file_path.to_string())
            }
            Err(reason) => ToolOutput::new(format!("{head}Not sent to the model: {reason}.")),
        }
    } else {
        ToolOutput::new(format!("{head}Image too large for vision (max 20MB)."))
    };
    Ok(output.with_title(format!("📷 {file_path}")))
}

/// Context budget for extracted PDF text, which is not on disk to re-read.
#[cfg(feature = "pdf")]
const PDF_OUTPUT_BUDGET_BYTES: usize = 64 * 1024;

/// Handle reading a PDF file: the text of the pages the selector names.
#[cfg(feature = "pdf")]
pub(super) async fn handle_pdf_file(
    path: &Path,
    file_path: &str,
    selector: Selector,
    session_id: &str,
) -> Result<ToolOutput> {
    let size = std::fs::metadata(path)?.len();
    let mut output = format!("PDF: {file_path} ({})\n", format_file_size(size));
    if size == 0 {
        output.push_str("The file is empty.");
        return Ok(ToolOutput::new(output));
    }
    let named = move |ranges: &[(usize, Option<usize>)], page: usize| {
        ranges
            .iter()
            .any(|(from, to)| *from <= page && to.is_none_or(|to| page <= to))
    };
    let wanted = move |page: u32, total: u32| match &selector {
        Selector::None | Selector::Raw => true,
        Selector::Lines { ranges, .. } => named(ranges, page as usize),
        Selector::Tail { count, ranges, .. } => {
            named(ranges, page as usize) || (total - page) < u32::try_from(*count).unwrap_or(u32::MAX)
        }
    };
    let path = path.to_path_buf();
    let found = match tokio::task::spawn_blocking(move || horon_agent_pdf::extract_pages(&path, wanted)).await? {
        Ok(found) => found,
        Err(error) => {
            output.push_str(&format!("The PDF can't be read: {error}."));
            return Ok(ToolOutput::new(output));
        }
    };
    output.push_str(&format!("Pages: {}\n", found.total));
    let mut without_text = Vec::new();
    for (page, text) in &found.pages {
        match text {
            Ok(text) if text.trim().is_empty() => without_text.push(page.to_string()),
            Ok(text) => output.push_str(&format!("\n--- Page {page} ---\n{}\n", text.trim())),
            Err(error) => output.push_str(&format!("\n--- Page {page} ---\n(This page can't be read: {error})\n")),
        }
    }
    if found.pages.is_empty() {
        output.push_str(&format!(
            "No page is in the range: a selector on a PDF picks pages, 1 to {}.",
            found.total
        ));
    }
    if !without_text.is_empty() {
        output.push_str(&format!(
            "\nNo text on page {}: probably a scan or a drawing. To see one, make a picture of it with `bash` (`pdftoppm -r 100 -png -f PAGE -l PAGE FILE OUT`) and `read` that.\n",
            without_text.join(", ")
        ));
    }
    // Extracted text is not on disk; a long PDF is condensed with the full
    // text kept as an artifact rather than cut per page.
    Ok(ToolOutput::new(artifacts::condense_for_context(
        session_id,
        "read",
        output,
        PDF_OUTPUT_BUDGET_BYTES,
    )))
}

/// Handle reading a PDF file when PDF support is not compiled in.
#[cfg(not(feature = "pdf"))]
pub(super) async fn handle_pdf_file(path: &Path, file_path: &str, _: Selector, _: &str) -> Result<ToolOutput> {
    let size = format_file_size(std::fs::metadata(path)?.len());
    Ok(ToolOutput::new(format!(
        "PDF: {file_path} ({size})\nPDF text extraction is not available in this build. Rebuild with the `pdf` feature enabled to extract text."
    )))
}

/// Says what a file that is no UTF-8 text is, and what opens it.
pub(super) fn not_text(file_path: &str, bytes: &[u8]) -> String {
    let encoded = |name: &str, iconv: &str| {
        format!(
            "{file_path} is not UTF-8 text but {name}. Read it with `bash`: `iconv -f {iconv} -t UTF-8 FILE`. To change it, convert it, edit the copy and convert that back."
        )
    };
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return encoded("UTF-16", "UTF-16");
    }
    if bytes.starts_with(b"PK\x03\x04") {
        let parts = [
            ("word/", "a Word document", "word/document.xml"),
            (
                "xl/",
                "an Excel workbook",
                "xl/sharedStrings.xml xl/worksheets/sheet1.xml",
            ),
            ("ppt/", "a PowerPoint file", "ppt/slides/slide1.xml"),
            ("content.xml", "an OpenDocument file", "content.xml"),
        ];
        for (part, name, text) in parts {
            if bytes.windows(part.len()).any(|window| window == part.as_bytes()) {
                return format!(
                    "{file_path} is {name}, a ZIP file of XML. Read its text with `bash`, for example `unzip -p FILE {text}`, or a library such as `python-docx` or `openpyxl`."
                );
            }
        }
    }
    if let Some((name, iconv)) = older_encoding(bytes) {
        return encoded(name, iconv);
    }
    if !bytes.contains(&0) {
        return format!(
            "{file_path} is not UTF-8 text. Look at its bytes with `od -c` in `bash`, or convert it first, for example `iconv -f <its encoding> -t UTF-8`."
        );
    }
    format!("Binary file detected: {file_path}\nUse appropriate tools to handle binary files.")
}

/// What the text is written in and the name `iconv` has for that.
fn older_encoding(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.contains(&0) {
        None
    } else if reads_as(encoding_rs::EUC_KR, bytes, |c| ('가'..='힣').contains(&c)) {
        Some(("Korean text in CP949 (EUC-KR)", "CP949"))
    } else if reads_as(encoding_rs::SHIFT_JIS, bytes, |c| ('ぁ'..='ヿ').contains(&c)) {
        Some(("Japanese text in Shift_JIS", "CP932"))
    } else {
        None
    }
}

/// UTF-8 text with a few broken places, such as a log that a cut line or a
/// program's raw output went into: the text, and what to say about them.
pub(super) fn nearly_text(bytes: &[u8]) -> Option<(String, String)> {
    if bytes.contains(&0) || older_encoding(bytes).is_some() {
        return None;
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    let broken = text.matches(char::REPLACEMENT_CHARACTER).count();
    let note = format!(
        "\n[{broken} byte sequences in this file are not UTF-8 and read as \u{FFFD}. The edit tools refuse the file; change it with a command such as `sed`.]\n"
    );
    (broken * 20 <= text.chars().count()).then_some((text, note))
}

/// Whether the bytes are whole text in `encoding` that is mostly written in
/// the script `expected` knows.
fn reads_as(encoding: &'static encoding_rs::Encoding, bytes: &[u8], expected: impl Fn(char) -> bool) -> bool {
    let (text, _, broken) = encoding.decode(bytes);
    let foreign = text.chars().filter(|c| c.is_alphabetic() && !c.is_ascii());
    let (known, all) = foreign.fold((0usize, 0usize), |(known, all), c| {
        (known + usize::from(expected(c)), all + 1)
    });
    !broken && all > 0 && known * 2 > all
}

#[cfg(test)]
#[path = "read_media_tests.rs"]
mod tests;
