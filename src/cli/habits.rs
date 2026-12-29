//! Command lines people know from other agents, and what they are called here.

use std::ffi::OsString;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, Parser};

use super::args::Args;

/// Parse the command line. A usage error that looks like another agent's way of
/// saying something ends with the way horon says it.
pub(super) fn parse_args() -> Args {
    let argv: Vec<OsString> = std::env::args_os().collect();
    Args::try_parse_from(&argv).unwrap_or_else(|error| {
        let Some(instead) = instead_of(&error, &argv) else {
            error.exit();
        };
        if error.print().is_ok() {
            eprintln!("\nIn horon this is: {instead}");
        }
        std::process::exit(error.exit_code());
    })
}

fn instead_of(error: &clap::Error, argv: &[OsString]) -> Option<String> {
    const SEND: &str = "horon run \"<message>\"";
    let text = |kind| match error.get(kind) {
        Some(ContextValue::String(text)) => text.as_str(),
        _ => "",
    };
    let usage_subcommand = || match error.get(ContextKind::Usage) {
        Some(ContextValue::StyledStr(usage)) => usage
            .to_string()
            .split_whitespace()
            .nth(2)
            .filter(|token| token.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
            .map(str::to_string),
        _ => None,
    };
    let at_root = || usage_subcommand().is_none();
    let in_mcp = || usage_subcommand().as_deref() == Some("mcp");
    let root_short_p = || {
        let cmd = Args::command();
        for arg in argv.iter().skip(1) {
            let Some(token) = arg.to_str() else {
                continue;
            };
            if token == "-p" || (token.starts_with("-p") && !token.starts_with("--")) {
                return true;
            }
            if cmd
                .get_subcommands()
                .any(|sub| sub.get_name() == token || sub.get_all_aliases().any(|alias| alias == token))
            {
                return false;
            }
        }
        false
    };
    let is_message = |text: &str| text.contains(char::is_whitespace) || !text.is_ascii();
    let known = match error.kind() {
        ErrorKind::InvalidSubcommand => match text(ContextKind::InvalidSubcommand) {
            "exec" | "chat" | "ask" if at_root() => Some(SEND),
            "resume" if at_root() => Some("horon --resume [id]"),
            "continue" if at_root() => Some("horon --continue"),
            "add" if in_mcp() => {
                let file = crate::storage::home_file("mcp.json");
                return Some(format!("an entry under \"mcpServers\" in {file}"));
            }
            other if at_root() => is_message(other).then_some(SEND),
            _ => None,
        },
        ErrorKind::UnknownArgument if at_root() => match text(ContextKind::InvalidArg) {
            "--print" | "--prompt" => Some(SEND),
            "-c" => Some("horon --continue"),
            "-r" => Some("horon --resume [id]"),
            _ => None,
        },
        // `-p` is the provider here and "print" elsewhere.
        ErrorKind::ValueValidation
            if at_root() && root_short_p() && text(ContextKind::InvalidArg).starts_with("--provider") =>
        {
            is_message(text(ContextKind::InvalidValue)).then_some(SEND)
        }
        _ => None,
    };
    known.map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_from_another_agent_names_the_one_here() {
        let said = |line: &[&str]| {
            let argv: Vec<OsString> = std::iter::once("horon")
                .chain(line.iter().copied())
                .map(OsString::from)
                .collect();
            let error = Args::try_parse_from(&argv).expect_err("not a horon command line");
            instead_of(&error, &argv)
        };
        let send = Some("horon run \"<message>\"".to_string());
        for line in [
            &["fix the bug"][..],
            &["안녕"],
            &["-p", "fix it"],
            &["--print", "x"],
            &["exec", "x"],
            &["exec", "run"],
        ] {
            assert_eq!(said(line), send, "{line:?}");
        }
        assert!(said(&["mcp", "add", "x"]).is_some_and(|instead| instead.contains("mcp.json")));
        assert_eq!(said(&["-c"]).as_deref(), Some("horon --continue"));
        assert_eq!(said(&["resume"]).as_deref(), Some("horon --resume [id]"));
        for no_hint in [
            &["session", "add"][..],
            &["sesion"],
            &["-p", "nope"],
            &["--provider", "fix it"],
            &["--timezone", "Asia Seoul"],
            &["--language", "없는언어"],
            &["run", "--max-cost", "5 USD", "hi"],
            &["run", "-p", "fix it"],
            &["run", "--print", "hi"],
            &["session", "rename", "fox", "-c"],
            &["session", "my session"],
            &["mcp", "resume"],
            &["config", "exec"],
        ] {
            assert_eq!(said(no_hint), None, "{no_hint:?}");
        }
    }
}
