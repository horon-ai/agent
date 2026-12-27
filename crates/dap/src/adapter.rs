//! Which debugger runs a program, and how it wants to be asked.

use anyhow::{Result, bail};
use horon_agent_platform::fs::{find_on_path, is_executable};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Applies the caller's limits and environment to a command before it runs.
///
/// Every process this crate starts goes through it, the ones that only ask
/// which debugger is there included: the interpreter they start can be a file
/// of the project, which the program being debugged may have written.
pub type Confine<'a> = &'a (dyn Fn(Command) -> Result<Command> + Send + Sync);

/// What to debug.
#[derive(Clone, Debug)]
pub enum Start {
    Launch {
        /// An executable, a script, or a Go package folder.
        program: Option<PathBuf>,
        /// A Python module to run instead of a file, such as `pytest`.
        module: Option<String>,
        args: Vec<String>,
        cwd: PathBuf,
        env: BTreeMap<String, String>,
        stop_on_entry: bool,
    },
    Attach {
        pid: u32,
        cwd: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Lldb,
    Gdb,
    Python,
    Go,
}

/// How the adapter exchanges messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wire {
    Stdio,
    /// The adapter connects to an address that ends its command line.
    Dials,
}

/// A debugger that is installed here.
#[derive(Clone, Debug)]
pub struct Adapter {
    kind: Kind,
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
}

impl Adapter {
    /// The debugger for `start`, or the one the caller asked for by `name`.
    ///
    /// # Errors
    /// When it is not installed; the message says how to get it.
    pub async fn find(name: Option<&str>, start: &Start, confine: Confine<'_>) -> Result<Self> {
        let kinds = match name {
            Some("lldb") => vec![Kind::Lldb],
            Some("gdb") => vec![Kind::Gdb],
            Some("python") => vec![Kind::Python],
            Some("go") => vec![Kind::Go],
            Some(other) => bail!("unknown adapter {other:?}: use lldb, gdb, python or go"),
            None => suited(start),
        };
        for kind in &kinds {
            if let Some((program, args)) = locate(*kind, start, confine).await? {
                return Ok(Self {
                    kind: *kind,
                    program,
                    args,
                });
            }
        }
        bail!(match kinds[0] {
            Kind::Lldb => "no native debugger found: install `lldb-dap` (part of LLVM and Xcode) or gdb 14 or later",
            Kind::Gdb => "gdb 14 or later was not found on PATH",
            Kind::Python =>
                "debugpy was not found: run `pip install debugpy` in the project's environment, or `uv tool install debugpy`",
            Kind::Go => "Delve was not found: run `go install github.com/go-delve/delve/cmd/dlv@latest`",
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(program: PathBuf, args: Vec<String>) -> Self {
        let plays_gdb = args.last().is_some_and(|part| part == "gdb");
        Self {
            kind: if plays_gdb { Kind::Gdb } else { Kind::Python },
            program,
            args,
        }
    }

    #[must_use]
    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Lldb => "lldb-dap",
            Kind::Gdb => "gdb",
            Kind::Python => "debugpy",
            Kind::Go => "delve",
        }
    }

    pub(crate) fn wire(&self) -> Wire {
        match self.kind {
            Kind::Go => Wire::Dials,
            _ => Wire::Stdio,
        }
    }

    /// Whether the program runs as soon as it is asked for, configured or not.
    ///
    /// gdb 14 and 15 do that, so breakpoints have to be there before.
    pub(crate) fn runs_at_once(&self, start: &Start) -> bool {
        self.kind == Kind::Gdb && matches!(start, Start::Launch { .. })
    }

    /// Whether a resumed program that says nothing has to be asked about. gdb
    /// accepts a step that it then finds impossible and doesn't tell.
    pub(crate) fn may_stay_stopped(&self) -> bool {
        self.kind == Kind::Gdb
    }

    /// Whether the program is compiled before it starts, which can take minutes.
    pub(crate) fn builds(&self, start: &Start) -> bool {
        matches!(start, Start::Launch { program, .. } if self.kind == Kind::Go && go_mode(program.as_deref()) != "exec")
    }

    /// Variables the debugger itself has to have for the program to get them.
    ///
    /// gdb replaces the whole environment with the one it is told, `PATH`
    /// included, but passes on its own.
    pub(crate) fn own_env(&self, start: &Start) -> BTreeMap<String, String> {
        match start {
            Start::Launch { env, .. } if self.kind == Kind::Gdb => env.clone(),
            _ => BTreeMap::new(),
        }
    }

    /// `repl` runs a statement or a debugger command where the adapter offers
    /// that. gdb takes only commands there, so it gets plain expressions, and so
    /// does LLDB: its `n` is a step even when the program has an `n`.
    pub(crate) fn evaluate_context(&self) -> &'static str {
        match self.kind {
            Kind::Gdb | Kind::Lldb => "watch",
            _ => "repl",
        }
    }

    /// Whether what is no expression can be a command, such as `register read`.
    /// A single word is a name that was not found.
    pub(crate) fn takes_commands(&self, expression: &str) -> bool {
        let words = expression.trim().split_once(' ');
        self.kind == Kind::Lldb
            && words.is_some_and(|(command, rest)| {
                command.bytes().all(|byte| byte.is_ascii_lowercase())
                    && rest
                        .trim_start()
                        .starts_with(|next: char| next.is_ascii_alphanumeric() || next == '-')
            })
    }

    /// The command that shows a value with everything in it. The parts LLDB
    /// lists go one level deep, which for a Rust `Vec` or `Option` is nothing yet.
    /// A call or an assignment is not made a second time.
    pub(crate) fn whole_value(&self, expression: &str) -> Option<String> {
        (self.kind == Kind::Lldb && !expression.contains(['(', '=', '+', '-', '`']))
            .then(|| format!("expression -- {expression}"))
    }

    /// The request that starts the program, and its arguments.
    pub(crate) fn request(&self, start: &Start) -> (&'static str, Value) {
        match start {
            Start::Attach { pid, .. } => (
                "attach",
                match self.kind {
                    Kind::Lldb | Kind::Gdb => json!({"pid": pid}),
                    Kind::Python => json!({"processId": pid, "subProcess": false}),
                    Kind::Go => json!({"mode": "local", "processId": pid}),
                },
            ),
            Start::Launch {
                program,
                module,
                args,
                cwd,
                env,
                stop_on_entry,
            } => {
                let mut wanted = Map::new();
                wanted.insert("args".into(), json!(args));
                wanted.insert("cwd".into(), json!(cwd));
                wanted.insert("env".into(), json!(env));
                wanted.insert("stopOnEntry".into(), json!(stop_on_entry));
                if let Some(program) = program {
                    wanted.insert("program".into(), json!(program));
                }
                match self.kind {
                    Kind::Lldb => {
                        // Older versions read only this form.
                        let pairs: Vec<String> = env.iter().map(|(name, value)| format!("{name}={value}")).collect();
                        wanted.insert("env".into(), json!(pairs));
                    }
                    Kind::Gdb => {
                        wanted.remove("env");
                        wanted.insert("stopAtBeginningOfMainSubprogram".into(), json!(stop_on_entry));
                    }
                    Kind::Python => {
                        if let Some(module) = module {
                            wanted.insert("module".into(), json!(module));
                        }
                        if let Some(python) = project_python(cwd) {
                            wanted.insert("python".into(), json!([python]));
                        }
                        wanted.insert("console".into(), json!("internalConsole"));
                        wanted.insert("redirectOutput".into(), json!(true));
                        wanted.insert("subProcess".into(), json!(false));
                    }
                    Kind::Go => {
                        // Delve builds a package, so a source file stands for its folder.
                        if let Some(file) = program.as_deref().filter(|file| is_go_file(file)) {
                            wanted.insert("program".into(), json!(file.parent()));
                        }
                        wanted.insert("mode".into(), json!(go_mode(program.as_deref())));
                        wanted.insert("outputMode".into(), json!("remote"));
                    }
                }
                ("launch", Value::Object(wanted))
            }
        }
    }
}

/// Debuggers for a program, the preferred one first.
fn suited(start: &Start) -> Vec<Kind> {
    let native = vec![Kind::Lldb, Kind::Gdb];
    let Start::Launch { program, module, .. } = start else {
        return native;
    };
    let Some(program) = program else {
        return if module.is_some() { vec![Kind::Python] } else { native };
    };
    match program.extension().and_then(|extension| extension.to_str()) {
        Some("py") => vec![Kind::Python],
        Some("go") => vec![Kind::Go],
        _ if program.is_dir() => vec![Kind::Go],
        _ => native,
    }
}

fn is_go_file(program: &Path) -> bool {
    program.extension().is_some_and(|extension| extension == "go")
}

fn go_mode(program: Option<&Path>) -> &'static str {
    let Some(program) = program else {
        return "exec";
    };
    let stem = program.file_stem().and_then(|stem| stem.to_str()).unwrap_or("");
    match (is_go_file(program), program.is_dir()) {
        (true, _) if stem.ends_with("_test") => "test",
        (true, _) | (_, true) => "debug",
        _ => "exec",
    }
}

async fn locate(kind: Kind, start: &Start, confine: Confine<'_>) -> Result<Option<(PathBuf, Vec<String>)>> {
    Ok(match kind {
        Kind::Lldb => {
            let versioned = (17..=30).rev().map(|version| format!("lldb-dap-{version}"));
            let mut names = std::iter::once("lldb-dap".to_string()).chain(versioned);
            let mut found = names.find_map(|name| find_on_path(&name));
            // Xcode keeps it out of PATH.
            if found.is_none()
                && let Some(xcrun) = find_on_path("xcrun")
                && let Some(xcode) = printed(&xcrun, &["-f", "lldb-dap"], confine).await?
            {
                found = Some(PathBuf::from(xcode.trim())).filter(|program| is_executable(program));
            }
            found.map(|program| (program, Vec::new()))
        }
        Kind::Gdb => {
            let Some(gdb) = find_on_path("gdb") else {
                return Ok(None);
            };
            let version = printed(&gdb, &["--version"], confine).await?;
            let speaks = version
                .and_then(|version| gdb_major(&version))
                .is_some_and(|major| major >= 14);
            if !speaks {
                return Ok(None);
            }
            let mut args = vec!["--quiet".to_string(), "--interpreter=dap".to_string()];
            // Read now, the program's lines and functions are known when the
            // breakpoints are set.
            if let Start::Launch {
                program: Some(program), ..
            } = start
            {
                if !is_object_file(program) {
                    bail!("{} is not an executable that gdb can run", program.display());
                }
                args.extend(program.to_str().map(str::to_string));
            }
            Some((gdb, args))
        }
        Kind::Python => {
            if let Some(found) = find_on_path("debugpy-adapter") {
                return Ok(Some((found, Vec::new())));
            }
            let (Start::Launch { cwd, .. } | Start::Attach { cwd, .. }) = start;
            // A tool install keeps its interpreter in the first line of its script.
            let of_the_tool = find_on_path("debugpy").and_then(|script| {
                let Ok(text) = std::fs::read_to_string(script) else {
                    return None;
                };
                Some(PathBuf::from(text.lines().next()?.strip_prefix("#!")?.trim()))
            });
            let candidates = [
                project_python(cwd),
                find_on_path("python3"),
                find_on_path("python"),
                of_the_tool,
            ];
            for python in candidates.into_iter().flatten() {
                let wanted = ["-c", "import debugpy.adapter"];
                if printed(&python, &wanted, confine).await?.is_some() {
                    return Ok(Some((python, vec!["-m".into(), "debugpy.adapter".into()])));
                }
            }
            None
        }
        Kind::Go => find_on_path("dlv").map(|dlv| (dlv, vec!["dap".into()])),
    })
}

/// The interpreter of the virtual environment that belongs to the project.
fn project_python(cwd: &Path) -> Option<PathBuf> {
    let active = std::env::var_os("VIRTUAL_ENV").map(PathBuf::from);
    let nearby = cwd
        .ancestors()
        .flat_map(|folder| [folder.join(".venv"), folder.join("venv")]);
    active
        .into_iter()
        .chain(nearby)
        .flat_map(|folder| [folder.join("bin/python"), folder.join("Scripts/python.exe")])
        .find(|python| is_executable(python))
}

/// Standard output of a command that succeeded. One that cannot run or takes too
/// long is a debugger that is not there; one that cannot be confined is an error.
async fn printed(program: &Path, args: &[&str], confine: Confine<'_>) -> Result<Option<String>> {
    let mut command = Command::new(program);
    command.args(args);
    let mut command = confine(command)?;
    horon_agent_platform::process::hide_console_window(&mut command);
    let mut command = tokio::process::Command::from(command);
    command.stdin(std::process::Stdio::null()).kill_on_drop(true);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(20), command.output()).await;
    Ok(match answer {
        Ok(Ok(output)) if output.status.success() => Some(String::from_utf8_lossy(&output.stdout).into_owned()),
        _ => None,
    })
}

/// Whether the file starts like a program for Linux, Windows or macOS.
fn is_object_file(program: &Path) -> bool {
    use std::io::Read as _;
    let mut start = [0; 4];
    let read = std::fs::File::open(program).and_then(|mut file| file.read_exact(&mut start));
    read.is_ok()
        && (start == *b"\x7fELF"
            || start.starts_with(b"MZ")
            || matches!(u32::from_le_bytes(start), 0xfeed_face | 0xfeed_facf | 0xbeba_feca))
}

/// `GNU gdb (Ubuntu 15.0.50.20240403-0ubuntu1) 15.0.50...` is 15.
fn gdb_major(version: &str) -> Option<u32> {
    let number = version.lines().next()?.rsplit(' ').next()?;
    let Ok(major) = number.split('.').next()?.parse() else {
        return None;
    };
    Some(major)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(program: Option<&str>, module: Option<&str>) -> Start {
        Start::Launch {
            program: program.map(PathBuf::from),
            module: module.map(str::to_string),
            args: vec!["-v".into()],
            cwd: "/work".into(),
            env: BTreeMap::from([("A".to_string(), "1".to_string())]),
            stop_on_entry: true,
        }
    }

    fn arguments(kind: Kind, start: &Start) -> Value {
        let adapter = Adapter {
            kind,
            program: PathBuf::new(),
            args: Vec::new(),
        };
        adapter.request(start).1
    }

    #[test]
    fn a_program_picks_its_debugger() {
        assert_eq!(suited(&launch(Some("/work/a.py"), None)), [Kind::Python]);
        assert_eq!(suited(&launch(None, Some("pytest"))), [Kind::Python]);
        assert_eq!(suited(&launch(Some("/work/main.go"), None)), [Kind::Go]);
        assert_eq!(
            suited(&launch(Some("/work/target/debug/app"), None)),
            [Kind::Lldb, Kind::Gdb]
        );
        assert_eq!(
            gdb_major("GNU gdb (Ubuntu 15.0.50.20240403-0ubuntu1) 15.0.50.20240403-git"),
            Some(15)
        );
        assert_eq!(gdb_major("GNU gdb (GDB) 13.2"), Some(13));
    }

    #[test]
    fn each_debugger_gets_the_arguments_it_reads() {
        let native = launch(Some("/work/app"), None);
        assert_eq!(arguments(Kind::Lldb, &native)["env"], json!(["A=1"]));
        // gdb would clear everything else from the environment.
        assert_eq!(arguments(Kind::Gdb, &native).get("env"), None);
        assert_eq!(
            arguments(Kind::Gdb, &native)["stopAtBeginningOfMainSubprogram"],
            json!(true)
        );
        let module = arguments(Kind::Python, &launch(None, Some("pytest")));
        assert_eq!((&module["module"], module.get("program")), (&json!("pytest"), None));
        let test = arguments(Kind::Go, &launch(Some("/work/a_test.go"), None));
        assert_eq!((&test["mode"], &test["program"]), (&json!("test"), &json!("/work")));
        assert_eq!(
            arguments(Kind::Go, &launch(Some("/work/app"), None))["mode"],
            json!("exec")
        );
        let attach = Start::Attach {
            pid: 7,
            cwd: "/".into(),
        };
        assert_eq!(arguments(Kind::Lldb, &attach), json!({"pid": 7}));
        assert_eq!(arguments(Kind::Go, &attach), json!({"mode": "local", "processId": 7}));
    }
}
