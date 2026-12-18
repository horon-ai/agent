use anyhow::{Result, anyhow};
use std::panic::AssertUnwindSafe;
use std::path::Path;

/// Extract text from a PDF.
///
/// `pdf_extract` panics on some exotic/malformed PDFs (e.g. "unexpected entry
/// in unicode map"). A panic inside a tool task kills the task and surfaces a
/// raw panic to the model, so recover it into a normal error (see #573).
pub fn extract_text(path: &Path) -> Result<String> {
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| pdf_extract::extract_text(path)));
    match result {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(err)) => Err(err.into()),
        Err(payload) => Err(anyhow!(
            "PDF text extraction failed (parser panic: {})",
            panic_message(&payload)
        )),
    }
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
