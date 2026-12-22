//! macOS system timezone lookup via the `/etc/localtime` symlink, with
//! CoreFoundation as the fallback.

use std::ffi::{CStr, c_char, c_void};
use std::path::Path;

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFTimeZoneCopySystem() -> *const c_void;
    fn CFTimeZoneGetName(tz: *const c_void) -> *const c_void;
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

/// Read the macOS system IANA timezone name (for example `"Asia/Seoul"`).
///
/// CoreFoundation resolves the same symlink after loading its own timezone
/// tables, so the link is read directly and the framework is asked only when
/// the link names no zone. A caller that honours `TZ` checks it first.
pub(crate) fn system_timezone() -> Option<String> {
    if let Ok(target) = std::fs::read_link(Path::new("/etc/localtime"))
        && let Some(name) = extract_zoneinfo_name(&target.to_string_lossy())
    {
        return Some(name);
    }
    // SAFETY: `CFTimeZoneCopySystem` returns an owned CFTimeZoneRef (or null)
    // that we release below; `CFTimeZoneGetName` returns a borrowed CFStringRef
    // valid until `tz` is released.
    unsafe {
        let tz = CFTimeZoneCopySystem();
        if tz.is_null() {
            return None;
        }
        let name = CFTimeZoneGetName(tz);
        let result = cf_string_to_rust(name);
        CFRelease(tz);
        result
    }
}

pub(crate) fn extract_zoneinfo_name(path: &str) -> Option<String> {
    let (_, rest) = path.rsplit_once("zoneinfo/")?;
    let trimmed = rest
        .trim()
        .trim_start_matches("posix/")
        .trim_start_matches("right/")
        .trim_matches('/');
    (!trimmed.is_empty() && trimmed != "localtime").then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_zoneinfo_name_reads_macos_symlink_targets() {
        assert_eq!(
            extract_zoneinfo_name("/var/db/timezone/zoneinfo/Asia/Seoul").as_deref(),
            Some("Asia/Seoul")
        );
        assert_eq!(
            extract_zoneinfo_name("/usr/share/zoneinfo/posix/America/New_York").as_deref(),
            Some("America/New_York")
        );
        assert_eq!(extract_zoneinfo_name("/etc/localtime"), None);
    }
}
