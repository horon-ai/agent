use anyhow::{Result, anyhow, bail};
use std::panic::AssertUnwindSafe;
use std::path::Path;

/// The text of some pages of a PDF.
pub struct Pages {
    /// How many pages the PDF has.
    pub total: u32,
    /// Page number and text of every page asked for, or why it can't be read.
    pub pages: Vec<(u32, Result<String>)>,
}

/// Extracts the text of the pages that `wanted(page, total)` picks.
///
/// `pdf_extract` panics on some exotic/malformed PDFs (e.g. "unexpected entry
/// in unicode map"). A panic inside a tool task kills the task and surfaces a
/// raw panic to the model, so recover it into a normal error (see #573), and
/// only for the page that has it.
pub fn extract_pages(path: &Path, wanted: impl Fn(u32, u32) -> bool) -> Result<Pages> {
    let doc = guarded(|| {
        let mut doc = pdf_extract::Document::load(path)?;
        if doc.is_encrypted() && doc.decrypt("").is_err() {
            bail!("it is protected with a password");
        }
        Ok(doc)
    })?;
    let numbers = guarded(|| Ok(doc.get_pages().into_keys().collect::<Vec<_>>()))?;
    let total = numbers.len() as u32;
    let pages = numbers.into_iter().filter(|page| wanted(*page, total)).map(|page| {
        let text = guarded(|| {
            let mut text = String::new();
            pdf_extract::output_doc_page(&doc, &mut pdf_extract::PlainTextOutput::new(&mut text), page)?;
            Ok(text)
        });
        (page, text)
    });
    Ok(Pages {
        total,
        pages: pages.collect(),
    })
}

fn guarded<T>(read: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(AssertUnwindSafe(read))
        .unwrap_or_else(|payload| Err(anyhow!("the parser failed: {}", panic_message(&payload))))
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}
