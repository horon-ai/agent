//! Render compact sender-attributed notices for incoming `<irc ...>` soft
//! interrupts so `horon-tui` and SDK clients display who messaged the session
//! without modifying ACP v1/v2 wire streams.

const PREVIEW_MAX_CHARS: usize = 72;

/// Derive the user-facing `SoftInterruptInjected.notice` from `point` and `content`.
///
/// Preserves the existing `native_tool_retry` notice verbatim and adds a single
/// compact `[IRC ...]` attribution line whenever `content` starts with an `<irc `
/// envelope. Non-IRC soft interrupts keep `None`.
pub(crate) fn format_soft_interrupt_notice(point: Option<&str>, content: Option<&str>) -> Option<String> {
    let raw = content?;
    if point == Some("native_tool_retry") {
        return Some(raw.to_string());
    }
    format_irc_envelope_notice(raw)
}

/// Format one `<irc ...>body</irc>` envelope as `[IRC ← sender] preview`.
pub(crate) fn format_irc_envelope_notice(raw: &str) -> Option<String> {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with("<irc ") {
        return None;
    }
    let close_tag = trimmed.find('>')?;
    let attrs = &trimmed[5..close_tag];
    let after_open = &trimmed[close_tag + 1..];
    let body_raw = match after_open.find("</irc>") {
        Some(end) => &after_open[..end],
        None => after_open,
    };

    let from = extract_attr(attrs, "from").map(unescape_attr);
    let handle = extract_attr(attrs, "handle").map(unescape_attr);
    let origin = extract_attr(attrs, "origin");
    let workspace = extract_attr(attrs, "workspace").map(unescape_attr);
    let broadcast = extract_attr(attrs, "broadcast") == Some("true");
    let external = origin == Some("external");

    let sender = match (handle.as_deref(), from.as_deref()) {
        (Some(h), Some(f)) if !h.is_empty() && h != f => format!("{h} ({f})"),
        (Some(h), _) if !h.is_empty() => h.to_string(),
        (_, Some(f)) if !f.is_empty() => f.to_string(),
        _ => "peer".to_string(),
    };
    let sender_with_ws = match (external, workspace.as_deref()) {
        (true, Some(ws)) if !ws.is_empty() => format!("{sender} @ {ws}"),
        _ => sender,
    };

    let prefix = if external {
        format!("[IRC external ← {sender_with_ws}]")
    } else if broadcast {
        format!("[IRC broadcast ← {sender_with_ws}]")
    } else {
        format!("[IRC ← {sender_with_ws}]")
    };

    let preview = compact_preview(body_raw, PREVIEW_MAX_CHARS);
    if preview.is_empty() {
        Some(prefix)
    } else {
        Some(format!("{prefix} {preview}"))
    }
}

fn extract_attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let mut offset = 0usize;
    while let Some(pos) = attrs[offset..].find(&needle) {
        let abs = offset + pos;
        let boundary_ok = abs == 0 || attrs.as_bytes()[abs - 1].is_ascii_whitespace();
        let value_start = abs + needle.len();
        if boundary_ok && let Some(end) = attrs[value_start..].find('"') {
            return Some(&attrs[value_start..value_start + end]);
        }
        offset = value_start;
    }
    None
}

fn unescape_attr(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn compact_preview(body: &str, max_chars: usize) -> String {
    let first_line = body.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    let mut out = String::with_capacity(first_line.len().min(max_chars + 3));
    let mut count = 0usize;
    let mut truncated = false;
    for ch in first_line.chars() {
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{format_irc_envelope_notice, format_soft_interrupt_notice};

    #[test]
    fn formats_internal_broadcast_and_external_irc_notices() {
        let dm = format_irc_envelope_notice(
            r#"<irc id="1" from="ses_child" handle="scout">Found the parser in src/parse.rs</irc>"#,
        )
        .expect("internal DM produces notice");
        assert_eq!(dm, "[IRC ← scout (ses_child)] Found the parser in src/parse.rs");

        let bcast = format_irc_envelope_notice(
            r#"<irc id="2" from="ses_root" handle="coordinator" broadcast="true">Pause edits now</irc>"#,
        )
        .expect("broadcast produces notice");
        assert_eq!(bcast, "[IRC broadcast ← coordinator (ses_root)] Pause edits now");

        let external = format_irc_envelope_notice(
            r#"<irc id="3" from="ses_ext" handle="api" origin="external" workspace="/repo/api">Check contract</irc>"#,
        )
        .expect("external DM produces notice");
        assert_eq!(external, "[IRC external ← api (ses_ext) @ /repo/api] Check contract");
    }

    #[test]
    fn preserves_native_tool_retry_and_ignores_non_irc_soft_interrupts() {
        assert_eq!(
            format_soft_interrupt_notice(Some("native_tool_retry"), Some("Retrying tool call")),
            Some("Retrying tool call".to_string())
        );
        assert_eq!(
            format_soft_interrupt_notice(Some("B"), Some("plain user steering")),
            None
        );
    }
}
