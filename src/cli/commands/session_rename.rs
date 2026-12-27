//! `session rename`: set or clear a session's custom display name.

use crate::session;
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize)]
struct SessionRenameOutput {
    session_id: String,
    display_name: String,
    title: Option<String>,
    cleared: bool,
}

pub(crate) fn run_session_rename_command(session_ref: &str, name: Option<&str>, clear: bool, json: bool) -> Result<()> {
    let resolved_id = session::find_session_by_name_or_id(session_ref)?;
    let mut session = session::Session::load(&resolved_id)?;

    if clear {
        session.rename_title(None);
    } else {
        let Some(name) = name.and_then(session::sanitize_session_title) else {
            anyhow::bail!("Provide a session name or use --clear");
        };
        session.rename_title(Some(name));
    }

    session.save()?;

    let output = SessionRenameOutput {
        session_id: session.id.clone(),
        display_name: session.display_name().to_string(),
        title: session.display_title().map(ToOwned::to_owned),
        cleared: clear,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else if clear {
        println!(
            "Cleared custom name for session {} ({}).",
            output.display_name, output.session_id
        );
    } else if let Some(title) = output.title.as_deref() {
        println!(
            "Renamed session {} ({}) to \"{}\".",
            output.display_name, output.session_id, title
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_and_bookmark_strip_ansi_escapes_and_control_chars() {
        let mut s = session::Session::create(None, None);
        s.rename_title(Some("줄바꿈\n제어\x1b[31m문자\x1b]52;c;ZXZpbA==\x07".to_string()));
        assert_eq!(s.display_title(), Some("줄바꿈 제어문자"));

        s.mark_saved(Some("\x1b[1m북마크\t라벨\r\n".to_string()));
        assert_eq!(s.display_title(), Some("북마크 라벨"));

        // Escape-only / control-only input becomes None rather than storing raw escapes.
        assert_eq!(session::sanitize_session_title("\x1b[31m\n\t\x1b]0;spoof\x07"), None);
    }
}
