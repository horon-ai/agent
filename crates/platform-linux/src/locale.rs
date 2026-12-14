//! Linux/Unix system locale file lookup (`/etc/locale.conf`, `/etc/default/locale`).

use std::path::Path;

const LOCALE_FILES: &[&str] = &["/etc/locale.conf", "/etc/default/locale"];

/// Read the system-wide locale setting from standard Unix locale config files.
pub(crate) fn system_locale() -> Option<String> {
    for path in LOCALE_FILES {
        if let Ok(contents) = std::fs::read_to_string(Path::new(path))
            && let Some(tag) = parse_locale_file(&contents)
        {
            return Some(tag);
        }
    }
    None
}

pub(crate) fn parse_locale_file(contents: &str) -> Option<String> {
    let mut lc_all = None;
    let mut lc_messages = None;
    let mut lang = None;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = strip_quotes(value.trim());
        if value.is_empty() {
            continue;
        }
        match key {
            "LC_ALL" => lc_all = Some(value.to_string()),
            "LC_MESSAGES" => lc_messages = Some(value.to_string()),
            "LANG" => lang = Some(value.to_string()),
            _ => {}
        }
    }

    lc_all.or(lc_messages).or(lang)
}

fn strip_quotes(raw: &str) -> &str {
    let raw = raw.trim();
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"')) || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        &raw[1..raw.len() - 1]
    } else {
        raw.split('#').next().unwrap_or(raw).trim()
    }
}
