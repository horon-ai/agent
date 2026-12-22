//! Confinement of a child process through the system's `sandbox-exec`.
//!
//! The tool applies the profile to itself and then becomes the command, so the
//! child keeps its process id and everything it starts is confined too.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use horon_agent_platform_api::Confinement;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Everything is allowed but changes to files; these exceptions follow it.
const PROFILE: &str = r##"(version 1)
(allow default)
(deny file-write*)
(allow file-write*
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/random")
  (literal "/dev/urandom")
  (literal "/dev/dtracehelper")
  (literal "/dev/tty")
  (literal "/dev/ptmx")
  (regex #"^/dev/ttys[0-9]+$"))
"##;

/// Unix sockets stay, but not the one that resolves names for this process: a
/// name can carry data out. A later rule wins over an earlier one.
const NO_NETWORK: &str = r#"(deny network*)
(allow network* (remote unix-socket))
(deny network-outbound (literal "/private/var/run/mDNSResponder"))
"#;

pub(crate) fn confine(command: Command, limits: &Confinement) -> io::Result<Command> {
    if !Path::new(SANDBOX_EXEC).exists() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this macOS has no /usr/bin/sandbox-exec",
        ));
    }
    let mut profile = String::from(PROFILE);
    let mut confined = Command::new(SANDBOX_EXEC);
    for (index, path) in real_paths(&limits.writable)?.iter().enumerate() {
        // A path is passed as a parameter, so no character in it is read as a rule.
        profile.push_str(&format!("(allow file-write* (subpath (param \"W{index}\")))\n"));
        let mut parameter = OsString::from(format!("W{index}="));
        parameter.push(path);
        confined.arg("-D").arg(parameter);
    }
    if !limits.network {
        profile.push_str(NO_NETWORK);
    }
    confined
        .arg("-p")
        .arg(profile)
        .arg(command.get_program())
        .args(command.get_args());
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => confined.env(name, value),
            None => confined.env_remove(name),
        };
    }
    if let Some(folder) = command.get_current_dir() {
        confined.current_dir(folder);
    }
    Ok(confined)
}

/// The paths as the kernel compares them, without symbolic links. A path that
/// does not exist is skipped.
fn real_paths(paths: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let mut real = Vec::with_capacity(paths.len());
    for path in paths {
        match std::fs::canonicalize(path) {
            Ok(path) => {
                // The compiler tools keep caches beside the user's temporary folder.
                if path.starts_with("/private/var/folders") && path.ends_with("T") {
                    real.push(path.with_file_name("C"));
                }
                real.push(path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(real)
}
