pub const QUIET_ENV: &str = "HORON_AGENT_QUIET";

pub fn set_quiet_enabled(enabled: bool) {
    if enabled {
        crate::env::set_var(QUIET_ENV, "1");
    } else {
        crate::env::remove_var(QUIET_ENV);
    }
}

pub fn quiet_enabled() -> bool {
    std::env::var(QUIET_ENV)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

pub fn stderr_info(message: impl AsRef<str>) {
    if !quiet_enabled() {
        eprintln!("{}", crate::output_style::terminal_text(message.as_ref()));
    }
}

/// Exit status after the reader of standard output went away, the one a shell
/// reports for a program that SIGPIPE stopped.
pub const CLOSED_STDOUT_EXIT: i32 = 141;

/// Whether `error` only says that the reader of standard output went away
/// (`horon … | head`).
pub fn is_closed_stdout(error: &anyhow::Error) -> bool {
    let kind = match (
        error.downcast_ref::<std::io::Error>(),
        error.downcast_ref::<serde_json::Error>(),
    ) {
        (Some(error), _) => Some(error.kind()),
        (None, Some(error)) => error.io_error_kind(),
        (None, None) => None,
    };
    kind == Some(std::io::ErrorKind::BrokenPipe)
}

/// End the process quietly, instead of with a panic and a crash bundle, when
/// `print!` finds that the reader of standard output went away.
///
/// Only for commands that print and exit: a daemon must outlive its reader.
pub fn exit_when_stdout_closes() {
    // EPIPE, and Windows' ERROR_BROKEN_PIPE and ERROR_NO_DATA.
    const CLOSED: [&str; 3] = ["(os error 32)", "(os error 109)", "(os error 232)"];
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let closed = info.payload().downcast_ref::<String>().is_some_and(|message| {
            message.starts_with("failed printing to stdout") && CLOSED.iter().any(|code| message.ends_with(code))
        });
        if closed {
            crate::logging::exit(CLOSED_STDOUT_EXIT);
        }
        previous(info);
    }));
}

/// `code` when stderr shows ANSI styles, else nothing.
pub fn stderr_style(code: &'static str) -> &'static str {
    if crate::console::stderr_supports_ansi() {
        code
    } else {
        ""
    }
}

pub fn terminal_title(title: impl AsRef<str>) -> String {
    crate::output_style::terminal_text(title.as_ref()).into_owned()
}

pub fn stderr_blank_line() {
    if !quiet_enabled() {
        eprintln!();
    }
}

/// Print each line centered to the terminal width (CLI update/restart banners).
///
/// Width comes from the `COLUMNS` environment variable (falling back to 80)
/// because the headless build carries no terminal-size library.
pub fn print_centered(msg: &str) {
    let msg = crate::output_style::terminal_text(msg);
    let width = terminal_width();
    for line in msg.lines() {
        let visible_len = visible_width(line);
        if visible_len >= width {
            println!("{}", line);
        } else {
            let pad = (width - visible_len) / 2;
            println!("{:>pad$}{}", "", line, pad = pad);
        }
    }
}

fn terminal_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|width| *width > 0)
        .unwrap_or(80)
}

fn visible_width(s: &str) -> usize {
    crate::message::strip_ansi_escape_sequences(s).chars().count()
}
