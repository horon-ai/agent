//! Removing terminal escape sequences from text.

fn next_escape_start(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b || (b == 0xc2 && i + 1 < bytes.len() && (0x80..=0x9f).contains(&bytes[i + 1])) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn consume_csi_bytes(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && (0x20..=0x3f).contains(&bytes[*i]) {
        *i += 1;
    }
    if *i < bytes.len() && (0x40..=0x7e).contains(&bytes[*i]) {
        *i += 1;
    }
}

fn consume_string_bytes(bytes: &[u8], i: &mut usize, allow_bel: bool) {
    while *i < bytes.len() {
        if allow_bel && bytes[*i] == 0x07 {
            *i += 1;
            break;
        }
        if bytes[*i] == 0x1b && *i + 1 < bytes.len() && bytes[*i + 1] == b'\\' {
            *i += 2;
            break;
        }
        if bytes[*i] == 0xc2 && *i + 1 < bytes.len() && bytes[*i + 1] == 0x9c {
            *i += 2;
            break;
        }
        *i += 1;
    }
}

/// Remove 7-bit and 8-bit ANSI CSI/OSC/DCS/2-byte escape sequences without
/// leaving parameter bytes like `[32m`, `31m`, or `]0;title` behind.
/// Fast-paths escape-free text (including UTF-8 punctuation like `·`) with
/// zero allocation.
pub fn strip_ansi_escapes(text: &str) -> std::borrow::Cow<'_, str> {
    let bytes = text.as_bytes();
    let Some(first) = next_escape_start(bytes, 0) else {
        return std::borrow::Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..first]);
    let mut i = first;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    consume_csi_bytes(bytes, &mut i);
                }
                b']' => {
                    i += 1;
                    consume_string_bytes(bytes, &mut i, true);
                }
                b'P' | b'X' | b'^' | b'_' => {
                    i += 1;
                    consume_string_bytes(bytes, &mut i, false);
                }
                b if (0x20..=0x7e).contains(&b) => {
                    i += 1;
                }
                _ => {}
            }
            continue;
        }
        if b == 0xc2 && i + 1 < bytes.len() && (0x80..=0x9f).contains(&bytes[i + 1]) {
            let c1 = bytes[i + 1];
            i += 2;
            match c1 {
                0x9b => consume_csi_bytes(bytes, &mut i),
                0x9d => consume_string_bytes(bytes, &mut i, true),
                0x90 | 0x98 | 0x9e | 0x9f => consume_string_bytes(bytes, &mut i, false),
                _ => {}
            }
            continue;
        }
        let next = next_escape_start(bytes, i).unwrap_or(bytes.len());
        out.push_str(&text[i..next]);
        i = next;
    }
    std::borrow::Cow::Owned(out)
}
