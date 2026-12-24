//! A full path, an alias or a package runner can bypass the plugin's PATH
//! launchers. Hand those launches to the same registered Tern chat before
//! opening a second SDK session or switching to the alternate screen.
use std::env;
use std::io::IsTerminal;
use std::process::Command;

pub(crate) fn chat() -> Option<i32> {
    if env::var_os("HORON_TERN_CHAT").as_deref()? != "1"
        || env::var_os("HORON_NO_TUI").is_some()
        || env::var_os("TERN_TSP").is_some_and(|v| v == "0")
        || ["STY", "ZELLIJ"]
            .iter()
            .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
        || !std::io::stdin().is_terminal()
        || !std::io::stdout().is_terminal()
    {
        return None;
    }
    if env::var_os("TMUX").is_some() {
        let probe = Command::new("tmux")
            .args(["show-options", "-qv", "@tern-tsp"])
            .output()
            .ok()?;
        if !probe.status.success() || probe.stdout.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
    } else if env::var_os("TERM_PROGRAM").is_none_or(|v| v != "tern")
        && env::var_os("TERN_PANE").is_none_or(|v| v.is_empty())
    {
        return None;
    }
    let mut command = Command::new(env::var_os("TERN_ACP").unwrap_or_else(|| "tern".into()));
    command.args(["acp", "horon"]).env_remove("HORON_TERN_CHAT");
    let mut flags = env::args_os().skip(1);
    let mut resume = false;
    while let Some(flag) = flags.next() {
        match flag.to_str()? {
            "--cwd" => command.current_dir(flags.next()?),
            "--add-dir" => command.arg("--add-dir").arg(flags.next()?),
            "--resume" if !resume => {
                resume = true;
                command.arg("--sessions")
            }
            "--session" if !resume => {
                resume = true;
                command.arg("--resume").arg(flags.next()?)
            }
            _ => return None,
        };
    }
    // A missing Tern executable is safe to fall back from. Once it starts,
    // propagate the exit status even when the user interrupts a turn.
    Some(command.status().ok()?.code().unwrap_or(1))
}
