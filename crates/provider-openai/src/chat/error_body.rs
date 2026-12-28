//! What a provider's error body says, in a line a person can read.
//!
//! Every wire answers with JSON of its own shape around one sentence. The
//! sentence and the codes beside it stay, since the shared classifiers and the
//! person both read them; the braces and quotes go.

use serde_json::{Map, Value};

/// The sentence of `body` with its codes, or `body` itself when it has none.
pub(super) fn readable(body: &str) -> String {
    let body = body.trim();
    if let Some(title) = page_title(body) {
        return format!("a web page titled \"{title}\"");
    }
    match serde_json::from_str::<Value>(body) {
        Ok(value) => sentence(&value).unwrap_or_else(|| body.to_string()),
        Err(_) => body.to_string(),
    }
}

fn sentence(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_string()).filter(|text| !text.is_empty()),
        // Gemini's stream endpoint answers with a list of one error.
        Value::Array(items) => items.first().and_then(sentence),
        Value::Object(fields) => {
            if let Some(text) = ["message", "detail", "error_description"]
                .iter()
                .find_map(|key| fields.get(*key).and_then(Value::as_str))
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                return Some(with_codes(text, fields));
            }
            fields.get("error").and_then(sentence)
        }
        _ => None,
    }
}

/// `text`, then what `fields` add to it: the kind of error, and the error of the
/// provider behind a router.
fn with_codes(text: &str, fields: &Map<String, Value>) -> String {
    let mut out = text.to_string();
    let mut codes: Vec<String> = Vec::new();
    for key in ["type", "code", "status", "param"] {
        let code = match fields.get(key) {
            Some(Value::String(code)) if !code.trim().is_empty() => code.trim().to_string(),
            Some(Value::Number(code)) => code.to_string(),
            _ => continue,
        };
        if key == "param" {
            codes.push(format!("param: {code}"));
        } else if !codes.contains(&code) && !text.contains(&code) {
            codes.push(code);
        }
    }
    if !codes.is_empty() {
        out.push_str(&format!(" ({})", codes.join(", ")));
    }
    if let Some(behind) = fields.get("metadata").and_then(|metadata| metadata.get("raw")) {
        let behind = behind.as_str().map(readable).or_else(|| sentence(behind));
        if let Some(behind) = behind.filter(|behind| !behind.is_empty() && !out.contains(behind.as_str())) {
            out.push_str(&format!(": {behind}"));
        }
    }
    out
}

/// The title of an HTML page, as a gateway in front of the provider sends one.
fn page_title(body: &str) -> Option<&str> {
    let lower = body.to_ascii_lowercase();
    if !lower.starts_with("<!doctype html") && !lower.starts_with("<html") {
        return None;
    }
    let from = lower.find("<title>")? + "<title>".len();
    let to = from + lower.get(from..)?.find("</title>")?;
    Some(body.get(from..to)?.trim()).filter(|title| !title.is_empty())
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn an_error_body_reads_as_its_sentence_with_its_codes() {
        let cases = [
            (
                r#"{"error":{"message":"No such model","type":"invalid_request_error","param":"model","code":"model_not_found"}}"#,
                "No such model (invalid_request_error, model_not_found, param: model)",
            ),
            (
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                "Overloaded (overloaded_error)",
            ),
            (
                r#"[{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT"}}]"#,
                "API key not valid. (400, INVALID_ARGUMENT)",
            ),
            (
                r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"{\"error\":{\"message\":\"slow down\"}}"}}}"#,
                "Provider returned error (429): slow down",
            ),
            (r#"{"error":"model 'x' not found"}"#, "model 'x' not found"),
            (r#"{"detail":"Not Found"}"#, "Not Found"),
            (
                "<html>\n<head><title>502 Bad Gateway</title></head></html>",
                "a web page titled \"502 Bad Gateway\"",
            ),
            // Nothing is lost when the shape is not one of these.
            (r#"{"detail":[{"loc":["body"]}]}"#, r#"{"detail":[{"loc":["body"]}]}"#),
            (r#"{"error":{}}"#, r#"{"error":{}}"#),
            ("upstream connect error", "upstream connect error"),
        ];
        for (body, expected) in cases {
            assert_eq!(readable(body), expected);
        }
    }
}
