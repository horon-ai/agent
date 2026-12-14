//! Linux and POSIX Unix system timezone lookup via `/etc/localtime`,
//! `/etc/timezone`, and `/etc/sysconfig/clock`.

use std::path::Path;

/// Read the system IANA timezone identifier without spawning a subprocess.
pub(crate) fn system_timezone() -> Option<String> {
    if let Ok(target) = std::fs::read_link(Path::new("/etc/localtime"))
        && let Some(name) = parse_zoneinfo_path(&target.to_string_lossy())
    {
        return Some(name);
    }
    if let Ok(contents) = std::fs::read_to_string(Path::new("/etc/timezone"))
        && let Some(name) = parse_etc_timezone(&contents)
    {
        return Some(name);
    }
    if let Ok(contents) = std::fs::read_to_string(Path::new("/etc/sysconfig/clock"))
        && let Some(name) = parse_clock_file(&contents)
    {
        return Some(name);
    }
    None
}

pub(crate) fn parse_zoneinfo_path(path: &str) -> Option<String> {
    let (_, rest) = path.rsplit_once("zoneinfo/")?;
    let trimmed = rest
        .trim()
        .trim_start_matches("posix/")
        .trim_start_matches("right/")
        .trim_matches('/');
    (!trimmed.is_empty() && trimmed != "localtime").then(|| trimmed.to_string())
}

pub(crate) fn parse_etc_timezone(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.split('#').next().unwrap_or(line).trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub(crate) fn parse_clock_file(contents: &str) -> Option<String> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key == "ZONE" || key == "TIMEZONE" {
            let unquoted = value.trim().trim_matches(|ch| ch == '"' || ch == '\'').trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoneinfo_symlink_and_config_parsers_extract_iana_names() {
        assert_eq!(
            parse_zoneinfo_path("../usr/share/zoneinfo/Asia/Seoul").as_deref(),
            Some("Asia/Seoul")
        );
        assert_eq!(
            parse_zoneinfo_path("/usr/share/zoneinfo/right/America/New_York").as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            parse_etc_timezone("# comment\nEurope/London\n").as_deref(),
            Some("Europe/London")
        );
        assert_eq!(
            parse_clock_file("UTC=true\nZONE=\"Asia/Tokyo\"\n").as_deref(),
            Some("Asia/Tokyo")
        );
    }
}
