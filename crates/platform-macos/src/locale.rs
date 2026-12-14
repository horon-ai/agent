//! macOS native user locale lookup via CoreFoundation.

use std::ffi::{CStr, c_char, c_void};

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFLocaleCopyPreferredLanguages() -> *const c_void;
    fn CFLocaleCopyCurrent() -> *const c_void;
    fn CFLocaleGetIdentifier(locale: *const c_void) -> *const c_void;
    fn CFArrayGetCount(the_array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
    fn CFStringGetCString(the_string: *const c_void, buffer: *mut c_char, buffer_size: isize, encoding: u32) -> u8;
    fn CFRelease(cf: *const c_void);
}

fn cf_string_to_rust(cf_str: *const c_void) -> Option<String> {
    if cf_str.is_null() {
        return None;
    }
    let mut buf = [0 as c_char; 128];
    // SAFETY: `cf_str` is a valid non-null CFStringRef and `buf` is writable
    // for its full byte length.
    let ok = unsafe { CFStringGetCString(cf_str, buf.as_mut_ptr(), buf.len() as isize, CF_STRING_ENCODING_UTF8) };
    if ok == 0 {
        return None;
    }
    // SAFETY: `CFStringGetCString` NUL-terminates `buf` on success.
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
    let Ok(raw_text) = cstr.to_str() else {
        return None;
    };
    let text = raw_text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Read the primary macOS preferred language tag (falling back to the current
/// locale identifier).
pub(crate) fn system_locale() -> Option<String> {
    // SAFETY: `CFLocaleCopyPreferredLanguages` returns an owned CFArrayRef (or
    // null) that we release below; elements retrieved with
    // `CFArrayGetValueAtIndex` are borrowed for the array's lifetime.
    unsafe {
        let langs = CFLocaleCopyPreferredLanguages();
        if !langs.is_null() {
            let count = CFArrayGetCount(langs);
            let mut found = None;
            for idx in 0..count {
                let item = CFArrayGetValueAtIndex(langs, idx);
                if let Some(tag) = cf_string_to_rust(item) {
                    found = Some(tag);
                    break;
                }
            }
            CFRelease(langs);
            if found.is_some() {
                return found;
            }
        }

        let current = CFLocaleCopyCurrent();
        if current.is_null() {
            return None;
        }
        let ident = CFLocaleGetIdentifier(current);
        let result = cf_string_to_rust(ident);
        CFRelease(current);
        result
    }
}
