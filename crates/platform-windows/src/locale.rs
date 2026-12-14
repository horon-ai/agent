//! Windows native user locale lookup via `GetUserDefaultLocaleName`.

const LOCALE_NAME_MAX_LENGTH: usize = 85;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
}

/// Read the current Windows user's BCP-47 locale name (for example `"ko-KR"`).
pub(crate) fn system_locale() -> Option<String> {
    let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: `buf` is writable for `LOCALE_NAME_MAX_LENGTH` UTF-16 code units.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let end = slice.iter().position(|&unit| unit == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..end]);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
