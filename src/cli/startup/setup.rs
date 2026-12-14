//! `horon setup`: check what this machine needs to run Horon, and install the
//! missing system packages with the platform's package manager.
//!
//! The check covers the interactive client (`horon-tui`), a model provider,
//! `git` (worktree isolation, git review), Python 3.10 or later (the `eval`
//! tool), the Linux clipboard reader the TUI pastes images with, and, on
//! request, the language servers the `lsp` tool starts. Nothing is installed
//! without a confirmation or `--yes`, and nothing runs with elevated rights
//! unless the package manager needs it and the user confirmed.
//!
//! The installers run this command after a first interactive install, and a
//! bare `horon` on a terminal runs it once when the home has never been set up
//! and no provider is configured, so every install method reaches it.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Serialize;

/// Set to any value to stop the installers and the first `horon` launch from
/// running setup on their own. `horon setup` itself still runs when asked.
pub(crate) const DISABLE_ENV: &str = "HORON_NO_SETUP";

/// File under the Horon home that records a finished setup run.
const MARKER_FILE: &str = "setup.json";

/// How long one version probe (`git --version`, ...) may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

const PROVIDER_FIX: &str = "horon provider add <name> --base-url <url> --model <id> --api-key-stdin";

pub(crate) struct SetupOptions {
    pub check: bool,
    pub yes: bool,
    pub lsp: bool,
    pub json: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Tier {
    /// Horon cannot start a session without it.
    Required,
    /// A built-in tool or TUI feature needs it.
    Recommended,
    /// Language servers for the `lsp` tool; installed only on request.
    Optional,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Ok,
    Missing,
    /// Does not apply here (platform, session type, or missing toolchain).
    NotApplicable,
}

/// A system package setup knows how to install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Package {
    Git,
    Python,
    WlClipboard,
    Xclip,
}

#[derive(Serialize)]
struct Item {
    id: &'static str,
    tier: Tier,
    state: State,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
    #[serde(skip)]
    package: Option<Package>,
    /// A command that installs this item without the system package manager
    /// (rustup, npm, go).
    #[serde(skip)]
    command: Option<Vec<String>>,
}

impl Item {
    fn new(id: &'static str, tier: Tier, state: State, detail: impl Into<String>) -> Self {
        Self {
            id,
            tier,
            state,
            detail: detail.into(),
            fix: None,
            package: None,
            command: None,
        }
    }

    fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    fn package(mut self, package: Package) -> Self {
        self.package = Some(package);
        self
    }

    fn command(mut self, command: &[&str]) -> Self {
        self.fix = Some(command.join(" "));
        self.command = Some(command.iter().map(|part| (*part).to_owned()).collect());
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manager {
    Brew,
    AptGet,
    Dnf,
    Pacman,
    Zypper,
    Apk,
    Pkg,
    Winget,
    Scoop,
}

impl Manager {
    fn program(self) -> &'static str {
        match self {
            Self::Brew => "brew",
            Self::AptGet => "apt-get",
            Self::Dnf => "dnf",
            Self::Pacman => "pacman",
            Self::Zypper => "zypper",
            Self::Apk => "apk",
            Self::Pkg => "pkg",
            Self::Winget => "winget",
            Self::Scoop => "scoop",
        }
    }

    /// System package managers that write outside the user's home.
    fn needs_root(self) -> bool {
        matches!(
            self,
            Self::AptGet | Self::Dnf | Self::Pacman | Self::Zypper | Self::Apk | Self::Pkg
        )
    }

    /// The name this manager installs `package` under, when it has one.
    fn package_name(self, package: Package) -> Option<&'static str> {
        match (self, package) {
            (Self::Winget, Package::Git) => Some("Git.Git"),
            (_, Package::Git) => Some("git"),
            (Self::Brew | Self::Scoop, Package::Python) => Some("python"),
            (Self::Pacman, Package::Python) => Some("python"),
            (Self::Winget, Package::Python) => Some("Python.Python.3.13"),
            (_, Package::Python) => Some("python3"),
            // Clipboard readers exist only for Linux sessions, from the
            // distribution's own package manager.
            (Self::AptGet | Self::Dnf | Self::Pacman | Self::Zypper | Self::Apk, Package::WlClipboard) => {
                Some("wl-clipboard")
            }
            (Self::AptGet | Self::Dnf | Self::Pacman | Self::Zypper | Self::Apk, Package::Xclip) => Some("xclip"),
            (_, Package::WlClipboard | Package::Xclip) => None,
        }
    }

    /// Commands that install `names` (already mapped through
    /// [`Self::package_name`]), without any privilege prefix.
    fn install_commands(self, names: &[&str]) -> Vec<Vec<String>> {
        if names.is_empty() {
            return Vec::new();
        }
        let with = |prefix: &[&str]| -> Vec<String> {
            prefix
                .iter()
                .chain(names.iter())
                .map(|part| (*part).to_owned())
                .collect()
        };
        match self {
            Self::Brew => vec![with(&["brew", "install"])],
            // debconf must not stop a package such as tzdata on a question.
            Self::AptGet => vec![
                ["env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "update"]
                    .iter()
                    .map(|part| (*part).to_owned())
                    .collect(),
                with(&["env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "install", "-y"]),
            ],
            Self::Dnf => vec![with(&["dnf", "install", "-y"])],
            Self::Pacman => vec![with(&["pacman", "-S", "--needed", "--noconfirm"])],
            Self::Zypper => vec![with(&["zypper", "--non-interactive", "install"])],
            // A fresh container has no package index until one is fetched.
            Self::Apk => vec![with(&["apk", "add", "--no-cache"])],
            Self::Pkg => vec![with(&["pkg", "install", "-y"])],
            Self::Scoop => vec![with(&["scoop", "install"])],
            Self::Winget => names
                .iter()
                .map(|id| {
                    [
                        "winget",
                        "install",
                        "--id",
                        id,
                        "--exact",
                        "--source",
                        "winget",
                        "--accept-package-agreements",
                        "--accept-source-agreements",
                    ]
                    .iter()
                    .map(|part| (*part).to_owned())
                    .collect()
                })
                .collect(),
        }
    }
}

/// The first package manager present on `os`, in the order setup prefers.
fn detect_manager(os: &str, present: impl Fn(&str) -> bool) -> Option<Manager> {
    let order: &[Manager] = match os {
        "macos" => &[Manager::Brew],
        "linux" => &[
            Manager::AptGet,
            Manager::Dnf,
            Manager::Pacman,
            Manager::Zypper,
            Manager::Apk,
            Manager::Brew,
        ],
        "freebsd" => &[Manager::Pkg],
        "windows" => &[Manager::Winget, Manager::Scoop],
        _ => &[],
    };
    order.iter().copied().find(|manager| present(manager.program()))
}

/// `command` as it must run: unchanged when no root is needed or the user is
/// root, behind `sudo` when that exists, and `None` when it cannot run here.
fn privileged(command: Vec<String>, manager: Manager, is_root: bool, has_sudo: bool) -> Option<Vec<String>> {
    if !manager.needs_root() || is_root {
        return Some(command);
    }
    if !has_sudo {
        return None;
    }
    Some(std::iter::once("sudo".to_owned()).chain(command).collect())
}

/// `(major, minor)` from `python --version` output such as `Python 3.12.1`.
/// Anything else (a Store stub's message, an empty line) is not a version.
fn parse_python_version(output: &str) -> Option<(u32, u32)> {
    let version = output.trim().strip_prefix("Python ")?;
    let mut parts = version.split('.');
    let major = parts.next()?.trim();
    let minor: String = parts.next()?.chars().take_while(char::is_ascii_digit).collect();
    match (major.parse(), minor.parse()) {
        (Ok(major), Ok(minor)) => Some((major, minor)),
        _ => None,
    }
}

/// Which clipboard reader a Linux session needs for image paste, if any.
fn clipboard_package(os: &str, wayland: bool, x11: bool) -> Option<Package> {
    if os != "linux" {
        return None;
    }
    if wayland {
        Some(Package::WlClipboard)
    } else if x11 {
        Some(Package::Xclip)
    } else {
        None
    }
}

/// What the first bare `horon` launch knows before deciding to run setup.
#[derive(Clone, Copy, Debug)]
struct FirstLaunch {
    disabled_by_env: bool,
    hosted: bool,
    marker_exists: bool,
    /// `config.toml` names at least one `[providers.<name>]` profile. Its
    /// credential may still come from the client's login flow, so a
    /// configured profile is a home someone already set up.
    provider_configured: bool,
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
}

/// Whether the first launch should look further (provider credentials), on
/// facts that cost no more than an environment read, the loaded config and
/// one file stat.
fn first_launch_may_run(facts: FirstLaunch) -> bool {
    !facts.disabled_by_env
        && !facts.hosted
        && !facts.marker_exists
        && !facts.provider_configured
        && facts.stdin_is_terminal
        && facts.stdout_is_terminal
}

fn marker_path() -> Result<PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join(MARKER_FILE))
}

fn write_marker() -> Result<()> {
    let path = marker_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    // A clock before 1970 records 0; the marker only needs to exist.
    let completed_at = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs(),
        Err(_) => 0,
    };
    let body = serde_json::json!({
        "version": horon_agent_build_meta::version(),
        "completed_at_unix": completed_at,
    });
    std::fs::write(&path, format!("{body}\n")).with_context(|| format!("write {}", path.display()))
}

/// Run setup once before the first bare `horon` launch of a home that has
/// never been set up and has no provider. A home that already has a provider
/// is recorded as set up, so later launches stop at the file stat. Nothing
/// here can stop the launch: a failure is reported and the client starts.
pub(crate) fn maybe_run_on_first_launch() {
    let marker_exists = marker_path().map(|path| path.exists()).unwrap_or(true);
    let facts = FirstLaunch {
        // `HORON_NO_TUI` asks for the headless path, which prompts for nothing.
        disabled_by_env: std::env::var_os(DISABLE_ENV).is_some()
            || std::env::var_os(crate::cli::tui_handoff::DISABLE_ENV).is_some(),
        hosted: std::env::var_os("HORON_AGENT_HOSTING_MODE").is_some(),
        marker_exists,
        provider_configured: !crate::config::config().providers.is_empty(),
        stdin_is_terminal: io::stdin().is_terminal(),
        stdout_is_terminal: io::stdout().is_terminal(),
    };
    if !first_launch_may_run(facts) {
        return;
    }
    // Record the run first, so an interrupted or failed setup is not offered
    // again on every launch; `horon setup` stays available.
    if let Err(error) = write_marker() {
        crate::logging::info(&format!("first launch: cannot record setup: {error:#}"));
    }
    if provider_ready() {
        return;
    }
    println!("Horon is not set up on this machine yet; running `horon setup` once.");
    println!("(Set {DISABLE_ENV}=1 to skip this; run `horon setup` any time.)");
    println!();
    if let Err(error) = run(SetupOptions {
        check: false,
        yes: false,
        lsp: false,
        json: false,
    }) {
        // The launch goes on: setup only prepares optional pieces, and the
        // client explains a missing provider itself.
        eprintln!("setup did not finish: {error:#}");
    }
    println!();
}

fn provider_ready() -> bool {
    crate::auth::AuthStatus::check_fast().has_any_available()
}

/// Full path of `name` on `PATH`, honouring `PATHEXT` on Windows.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let windows = std::env::consts::OS == "windows";
    let extensions: Vec<String> = if windows && Path::new(name).extension().is_none() {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| extensions.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|candidate| candidate.is_file() && horon_agent_platform::fs::is_executable(candidate))
}

fn present(name: &str) -> bool {
    which(name).is_some()
}

/// First line of `program args` when it exits successfully within the probe
/// timeout. A probe that cannot start, fails or hangs means the tool is not
/// usable, which is the answer setup needs; the reason goes to the log.
fn probe(program: &Path, args: &[&str]) -> Option<String> {
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            crate::logging::info(&format!("setup: cannot start {}: {error}", program.display()));
            return None;
        }
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < PROBE_TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
            outcome => {
                crate::logging::info(&format!("setup: stopping {} after {outcome:?}", program.display()));
                if let Err(error) = child.kill().and_then(|()| child.wait().map(drop)) {
                    crate::logging::info(&format!("setup: cannot stop {}: {error}", program.display()));
                }
                return None;
            }
        }
    }
    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(error) => {
            crate::logging::info(&format!("setup: cannot read {}: {error}", program.display()));
            return None;
        }
    };
    if !output.status.success() {
        return None;
    }
    // Python before 3.4 printed its version on stderr.
    let text = if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    let text = String::from_utf8_lossy(&text);
    Some(text.lines().next().map_or("", str::trim).to_owned())
}

fn check_tui(os: &str) -> Item {
    if os == "freebsd" {
        return Item::new(
            "horon-tui",
            Tier::Required,
            State::NotApplicable,
            "no interactive client is built for FreeBSD; Horon runs in headless mode",
        );
    }
    match crate::cli::tui_handoff::locate_tui() {
        Some(path) => Item::new("horon-tui", Tier::Required, State::Ok, path.display().to_string()),
        None => Item::new(
            "horon-tui",
            Tier::Required,
            State::Missing,
            "the interactive client is not installed",
        )
        .fix(crate::cli::tui_handoff::INSTALL_HINT),
    }
}

fn check_provider() -> Item {
    let profiles: Vec<&String> = crate::config::config().providers.keys().collect();
    if provider_ready() {
        let detail = if profiles.is_empty() {
            "a model provider credential is available".to_owned()
        } else {
            format!(
                "profiles: {}",
                profiles.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", ")
            )
        };
        return Item::new("provider", Tier::Required, State::Ok, detail);
    }
    if profiles.is_empty() {
        Item::new(
            "provider",
            Tier::Required,
            State::Missing,
            "no model provider is configured",
        )
        .fix(PROVIDER_FIX)
    } else {
        Item::new(
            "provider",
            Tier::Required,
            State::Missing,
            "no configured profile has a usable credential",
        )
        .fix("horon provider diagnose")
    }
}

/// `name` on `PATH`, unless it is one of the macOS `/usr/bin` stand-ins that
/// open the "install developer tools" window when the Command Line Tools are
/// missing; `xcode-select -p` answers that without a window.
fn real_tool(os: &str, name: &str) -> Option<PathBuf> {
    let path = which(name)?;
    if os == "macos" && path.starts_with("/usr/bin") && matches!(name, "git" | "python3") {
        which("xcode-select").and_then(|tool| probe(&tool, &["-p"]))?;
    }
    Some(path)
}

fn check_git(os: &str) -> Item {
    match real_tool(os, "git").and_then(|git| probe(&git, &["--version"])) {
        Some(version) => Item::new("git", Tier::Recommended, State::Ok, version),
        None => {
            let item = Item::new(
                "git",
                Tier::Recommended,
                State::Missing,
                "worktree isolation and git review need git",
            )
            .package(Package::Git);
            // macOS ships git with the Command Line Tools, without Homebrew.
            if os == "macos" {
                item.fix("xcode-select --install")
            } else {
                item
            }
        }
    }
}

fn check_python(os: &str) -> Item {
    let found = ["python3", "python"].into_iter().find_map(|name| {
        let path = real_tool(os, name)?;
        let version = probe(&path, &["--version"])?;
        Some((parse_python_version(&version)?, version))
    });
    match found {
        Some(((major, minor), version)) if (major, minor) >= (3, 10) => {
            Item::new("python", Tier::Recommended, State::Ok, version)
        }
        Some((_, version)) => Item::new(
            "python",
            Tier::Recommended,
            State::Missing,
            format!("{version} is older than the 3.10 the eval tool needs"),
        )
        .package(Package::Python),
        None => Item::new(
            "python",
            Tier::Recommended,
            State::Missing,
            "the eval tool needs Python 3.10 or later",
        )
        .package(Package::Python),
    }
}

fn check_clipboard(os: &str) -> Option<Item> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let x11 = std::env::var_os("DISPLAY").is_some();
    if os != "linux" {
        return None;
    }
    let Some(package) = clipboard_package(os, wayland, x11) else {
        return Some(Item::new(
            "clipboard",
            Tier::Recommended,
            State::NotApplicable,
            "no graphical session; image paste is not available over this terminal",
        ));
    };
    let (program, label) = match package {
        Package::WlClipboard => ("wl-paste", "wl-clipboard"),
        _ => ("xclip", "xclip"),
    };
    Some(if present("wl-paste") || present("xclip") {
        Item::new(
            "clipboard",
            Tier::Recommended,
            State::Ok,
            "an image clipboard reader is installed",
        )
    } else {
        Item::new(
            "clipboard",
            Tier::Recommended,
            State::Missing,
            format!("pasting images in the TUI needs `{program}` ({label})"),
        )
        .package(package)
    })
}

fn check_language_servers() -> Vec<Item> {
    let mut items = Vec::new();
    let rust_analyzer = which("rust-analyzer").and_then(|path| probe(&path, &["--version"]));
    items.push(match rust_analyzer {
        Some(version) => Item::new("rust-analyzer", Tier::Optional, State::Ok, version),
        None if present("rustup") => Item::new("rust-analyzer", Tier::Optional, State::Missing, "Rust").command(&[
            "rustup",
            "component",
            "add",
            "rust-analyzer",
        ]),
        None => Item::new("rust-analyzer", Tier::Optional, State::NotApplicable, "needs rustup"),
    });
    let npm = present("npm");
    for (id, language, packages) in [
        (
            "typescript-language-server",
            "TypeScript and JavaScript",
            &["typescript-language-server", "typescript"][..],
        ),
        ("pyright-langserver", "Python", &["pyright"][..]),
    ] {
        items.push(if present(id) {
            Item::new(id, Tier::Optional, State::Ok, "installed")
        } else if npm {
            let mut command = vec!["npm", "install", "-g"];
            command.extend_from_slice(packages);
            Item::new(id, Tier::Optional, State::Missing, language).command(&command)
        } else {
            Item::new(id, Tier::Optional, State::NotApplicable, "needs npm")
        });
    }
    items.push(if present("gopls") {
        Item::new("gopls", Tier::Optional, State::Ok, "installed")
    } else if present("go") {
        Item::new("gopls", Tier::Optional, State::Missing, "Go").command(&[
            "go",
            "install",
            "golang.org/x/tools/gopls@latest",
        ])
    } else {
        Item::new("gopls", Tier::Optional, State::NotApplicable, "needs go")
    });
    items
}

fn collect(os: &str) -> Vec<Item> {
    let mut items = vec![check_tui(os), check_provider(), check_git(os), check_python(os)];
    items.extend(check_clipboard(os));
    items.extend(check_language_servers());
    items
}

fn is_root(os: &str) -> bool {
    if os == "windows" {
        return false;
    }
    which("id")
        .and_then(|id| probe(&id, &["-u"]))
        .is_some_and(|uid| uid == "0")
}

/// The commands that install the missing recommended packages with `manager`.
/// A package the manager has no name for is left to the item's own fix.
fn package_commands(items: &[Item], manager: Manager) -> Vec<Vec<String>> {
    let names: Vec<&str> = items
        .iter()
        .filter(|item| item.state == State::Missing && item.tier == Tier::Recommended)
        .filter_map(|item| manager.package_name(item.package?))
        .collect();
    manager.install_commands(&names)
}

fn status_mark(state: State) -> &'static str {
    match state {
        State::Ok => "ok",
        State::Missing => "missing",
        State::NotApplicable => "n/a",
    }
}

fn print_report(items: &[Item], out: &mut impl Write) -> io::Result<()> {
    for (tier, title) in [
        (Tier::Required, "Required"),
        (Tier::Recommended, "Recommended"),
        (Tier::Optional, "Language servers (optional, --lsp)"),
    ] {
        writeln!(out, "{title}")?;
        for item in items.iter().filter(|item| item.tier == tier) {
            writeln!(out, "  {:<8} {:<27} {}", status_mark(item.state), item.id, item.detail)?;
            if item.state == State::Missing
                && let Some(fix) = &item.fix
            {
                writeln!(out, "  {:<8} {:<27} fix: {fix}", "", "")?;
            }
        }
    }
    Ok(())
}

fn ask(question: &str, default_yes: bool) -> Result<bool> {
    let hint = if default_yes { "[Y/n]" } else { "[y/N]" };
    print!("{question} {hint} ");
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer)? == 0 {
        return Ok(false);
    }
    Ok(match answer.trim().to_ascii_lowercase().as_str() {
        "" => default_yes,
        "y" | "yes" => true,
        _ => false,
    })
}

/// Run one install command with the terminal attached; `false` on failure.
fn run_command(command: &[String]) -> bool {
    println!("$ {}", command.join(" "));
    let Some((program, args)) = command.split_first() else {
        return false;
    };
    let Some(path) = which(program) else {
        eprintln!("  `{program}` is not on PATH");
        return false;
    };
    match Command::new(path).args(args).status() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("  exited with {status}");
            false
        }
        Err(error) => {
            eprintln!("  could not start: {error}");
            false
        }
    }
}

pub(crate) fn run(options: SetupOptions) -> Result<()> {
    let os = std::env::consts::OS;
    let items = collect(os);
    let required_missing = items
        .iter()
        .any(|item| item.tier == Tier::Required && item.state == State::Missing);

    if options.json {
        let manager = detect_manager(os, present);
        let body = serde_json::json!({
            "status": if required_missing { "attention" } else { "ok" },
            "package_manager": manager.map(Manager::program),
            "items": items,
        });
        let mut out = io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, &body)?;
        writeln!(out)?;
        drop(out);
        if required_missing {
            std::process::exit(1);
        }
        return Ok(());
    }

    print_report(&items, &mut io::stdout().lock())?;
    println!();
    if options.check {
        if required_missing {
            std::process::exit(1);
        }
        return Ok(());
    }

    let interactive = io::stdin().is_terminal();
    let manager = detect_manager(os, present);
    let mut planned: Vec<Vec<String>> = Vec::new();
    let mut manual: Vec<String> = Vec::new();
    let missing_packages = items
        .iter()
        .any(|item| item.tier == Tier::Recommended && item.state == State::Missing && item.package.is_some());
    match manager {
        Some(manager) => {
            let root = is_root(os);
            let sudo = present("sudo");
            for command in package_commands(&items, manager) {
                match privileged(command.clone(), manager, root, sudo) {
                    Some(command) => planned.push(command),
                    None => manual.push(format!("as root: {}", command.join(" "))),
                }
            }
        }
        None if missing_packages => manual.push(match os {
            "macos" => "install Homebrew (https://brew.sh), then run `horon setup` again".to_owned(),
            "windows" => "install winget (App Installer) or Scoop, then run `horon setup` again".to_owned(),
            _ => "no supported package manager was found; install the missing packages yourself".to_owned(),
        }),
        None => {}
    }

    let language_servers: Vec<Vec<String>> = items
        .iter()
        .filter(|item| item.tier == Tier::Optional && item.state == State::Missing)
        .filter_map(|item| item.command.clone())
        .collect();

    let mut failures = 0usize;
    if !planned.is_empty() {
        println!("Missing packages can be installed with:");
        for command in &planned {
            println!("  {}", command.join(" "));
        }
        let go = if options.yes {
            true
        } else if interactive {
            ask("Install them now?", true)?
        } else {
            println!("Not on a terminal: rerun `horon setup --yes` to install them.");
            false
        };
        if go {
            failures += planned.iter().filter(|command| !run_command(command)).count();
        }
    }
    for line in &manual {
        println!("Install by hand: {line}");
    }

    if !language_servers.is_empty() {
        let go = if options.lsp {
            true
        } else if interactive && !options.yes {
            println!();
            for command in &language_servers {
                println!("  {}", command.join(" "));
            }
            ask("Also install language servers for the lsp tool?", false)?
        } else {
            false
        };
        if go {
            failures += language_servers.iter().filter(|command| !run_command(command)).count();
        }
    }

    let after = collect(os);
    let changed: Vec<&Item> = after
        .iter()
        .filter(|item| {
            item.state == State::Ok
                && items
                    .iter()
                    .any(|before| before.id == item.id && before.state == State::Missing)
        })
        .collect();
    if !changed.is_empty() {
        println!();
        for item in changed {
            println!("Installed: {} ({})", item.id, item.detail);
        }
    }

    write_marker()?;
    println!();
    let still_needed: Vec<&Item> = after
        .iter()
        .filter(|item| item.tier == Tier::Required && item.state == State::Missing)
        .collect();
    if still_needed.is_empty() {
        println!("Setup is done. Run `horon` to start.");
    } else {
        println!("Still to do:");
        for item in still_needed {
            println!("  {}: {}", item.id, item.fix.as_deref().unwrap_or(&item.detail));
        }
    }
    if failures > 0 {
        anyhow::bail!("{failures} install command(s) failed; see the output above");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn manager_detection_follows_the_platform_order() {
        assert_eq!(detect_manager("macos", |p| p == "brew"), Some(Manager::Brew));
        assert_eq!(detect_manager("macos", |_| false), None);
        // apt-get wins over a Linuxbrew install on the same machine.
        assert_eq!(
            detect_manager("linux", |p| p == "brew" || p == "apt-get"),
            Some(Manager::AptGet)
        );
        assert_eq!(detect_manager("linux", |p| p == "pacman"), Some(Manager::Pacman));
        assert_eq!(detect_manager("freebsd", |p| p == "pkg"), Some(Manager::Pkg));
        assert_eq!(
            detect_manager("windows", |p| p == "scoop" || p == "winget"),
            Some(Manager::Winget)
        );
        assert_eq!(detect_manager("plan9", |_| true), None);
    }

    #[test]
    fn install_commands_name_each_managers_packages() {
        let names = |manager: Manager, packages: &[Package]| -> Vec<&'static str> {
            packages
                .iter()
                .filter_map(|package| manager.package_name(*package))
                .collect()
        };
        let all = [Package::Git, Package::Python, Package::WlClipboard];
        assert_eq!(
            Manager::AptGet.install_commands(&names(Manager::AptGet, &all)),
            vec![
                strings(&["env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "update"]),
                strings(&[
                    "env",
                    "DEBIAN_FRONTEND=noninteractive",
                    "apt-get",
                    "install",
                    "-y",
                    "git",
                    "python3",
                    "wl-clipboard",
                ]),
            ]
        );
        assert_eq!(
            Manager::Pacman.install_commands(&names(Manager::Pacman, &[Package::Python, Package::Xclip])),
            vec![strings(&["pacman", "-S", "--needed", "--noconfirm", "python", "xclip"])]
        );
        // Homebrew has no clipboard reader to offer; the item keeps its own fix.
        assert_eq!(
            Manager::Brew.install_commands(&names(Manager::Brew, &all)),
            vec![strings(&["brew", "install", "git", "python"])]
        );
        assert_eq!(
            Manager::Winget.install_commands(&names(Manager::Winget, &[Package::Git, Package::Python])),
            vec![
                strings(&[
                    "winget",
                    "install",
                    "--id",
                    "Git.Git",
                    "--exact",
                    "--source",
                    "winget",
                    "--accept-package-agreements",
                    "--accept-source-agreements",
                ]),
                strings(&[
                    "winget",
                    "install",
                    "--id",
                    "Python.Python.3.13",
                    "--exact",
                    "--source",
                    "winget",
                    "--accept-package-agreements",
                    "--accept-source-agreements",
                ]),
            ]
        );
        assert!(Manager::Dnf.install_commands(&[]).is_empty());
    }

    #[test]
    fn root_managers_run_behind_sudo_only_when_needed() {
        let install = strings(&["apt-get", "install", "-y", "git"]);
        assert_eq!(
            privileged(install.clone(), Manager::AptGet, false, true),
            Some(strings(&["sudo", "apt-get", "install", "-y", "git"]))
        );
        assert_eq!(
            privileged(install.clone(), Manager::AptGet, true, false),
            Some(install.clone())
        );
        assert_eq!(privileged(install, Manager::AptGet, false, false), None);
        let brew = strings(&["brew", "install", "git"]);
        assert_eq!(privileged(brew.clone(), Manager::Brew, false, true), Some(brew));
    }

    #[test]
    fn missing_recommended_packages_become_one_install() {
        let items = vec![
            Item::new("git", Tier::Recommended, State::Ok, "git version 2.47.0").package(Package::Git),
            Item::new("python", Tier::Recommended, State::Missing, "old").package(Package::Python),
            Item::new("clipboard", Tier::Recommended, State::Missing, "x").package(Package::Xclip),
            Item::new("provider", Tier::Required, State::Missing, "none"),
        ];
        assert_eq!(
            package_commands(&items, Manager::Dnf),
            vec![strings(&["dnf", "install", "-y", "python3", "xclip"])]
        );
        assert_eq!(
            package_commands(&items, Manager::Brew),
            vec![strings(&["brew", "install", "python"])]
        );
    }

    #[test]
    fn python_versions_parse_from_version_output() {
        assert_eq!(parse_python_version("Python 3.12.1"), Some((3, 12)));
        assert_eq!(parse_python_version("Python 3.10.0rc2\n"), Some((3, 10)));
        assert_eq!(parse_python_version("Python 3.9"), Some((3, 9)));
        assert_eq!(parse_python_version("Python 2.7.18"), Some((2, 7)));
        assert_eq!(parse_python_version(""), None);
        assert_eq!(parse_python_version("Microsoft Store"), None);
    }

    #[test]
    fn clipboard_reader_follows_the_linux_session() {
        assert_eq!(clipboard_package("linux", true, true), Some(Package::WlClipboard));
        assert_eq!(clipboard_package("linux", false, true), Some(Package::Xclip));
        assert_eq!(clipboard_package("linux", false, false), None);
        assert_eq!(clipboard_package("macos", true, true), None);
    }

    #[test]
    fn first_launch_runs_only_on_an_unset_terminal_home() {
        let fresh = FirstLaunch {
            disabled_by_env: false,
            hosted: false,
            marker_exists: false,
            provider_configured: false,
            stdin_is_terminal: true,
            stdout_is_terminal: true,
        };
        assert!(first_launch_may_run(fresh));
        assert!(!first_launch_may_run(FirstLaunch {
            disabled_by_env: true,
            ..fresh
        }));
        assert!(!first_launch_may_run(FirstLaunch { hosted: true, ..fresh }));
        assert!(!first_launch_may_run(FirstLaunch {
            marker_exists: true,
            ..fresh
        }));
        // A home with a provider profile goes straight to the client even
        // before its credential is entered.
        assert!(!first_launch_may_run(FirstLaunch {
            provider_configured: true,
            ..fresh
        }));
        assert!(!first_launch_may_run(FirstLaunch {
            stdin_is_terminal: false,
            ..fresh
        }));
        assert!(!first_launch_may_run(FirstLaunch {
            stdout_is_terminal: false,
            ..fresh
        }));
    }

    #[test]
    fn report_shows_fixes_only_for_missing_items() -> Result<()> {
        let items = vec![
            Item::new("git", Tier::Recommended, State::Ok, "git version 2.47.0").fix("unused"),
            Item::new(
                "provider",
                Tier::Required,
                State::Missing,
                "no model provider is configured",
            )
            .fix(PROVIDER_FIX),
            Item::new("gopls", Tier::Optional, State::NotApplicable, "needs go"),
        ];
        let mut out = Vec::new();
        print_report(&items, &mut out)?;
        let text = String::from_utf8(out)?;
        assert!(text.contains("missing  provider"), "{text}");
        assert!(text.contains(&format!("fix: {PROVIDER_FIX}")), "{text}");
        assert!(!text.contains("unused"), "{text}");
        assert!(text.contains("n/a      gopls"), "{text}");
        Ok(())
    }
}
