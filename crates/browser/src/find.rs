//! Finding an installed browser that speaks the DevTools protocol.

use horon_agent_platform::fs::{find_on_path, is_executable};
use std::path::PathBuf;

/// The programs themselves, before the scripts packages put on `PATH`.
const PROGRAMS: [&str; 5] = [
    "/opt/google/chrome/chrome",
    "/usr/lib/chromium/chromium",
    "/usr/lib64/chromium-browser/chromium-browser",
    "/opt/microsoft/msedge/msedge",
    "/opt/brave.com/brave/brave",
];
const COMMANDS: [&str; 7] = [
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "chrome",
    "microsoft-edge",
    "brave-browser",
];
/// Below `/Applications`.
const APPS: [&str; 4] = ["Google Chrome", "Chromium", "Microsoft Edge", "Brave Browser"];
/// Below the program folders of Windows, which always has Edge.
const WINDOWS: [&str; 4] = [
    "Google/Chrome/Application/chrome.exe",
    "Chromium/Application/chrome.exe",
    "Microsoft/Edge/Application/msedge.exe",
    "BraveSoftware/Brave-Browser/Application/brave.exe",
];

/// The browser this machine has, or `None`.
pub fn find() -> Option<PathBuf> {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let apps = [
        Some(PathBuf::from("/Applications")),
        folder("HOME").map(|home| home.join("Applications")),
    ];
    let apps = APPS.iter().flat_map(|app| {
        let inside = format!("{app}.app/Contents/MacOS/{app}");
        apps.iter().flatten().map(move |folder| folder.join(&inside))
    });
    let windows = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].map(folder);
    let windows = WINDOWS
        .iter()
        .flat_map(|program| windows.iter().flatten().map(move |folder| folder.join(program)));
    PROGRAMS
        .iter()
        .map(PathBuf::from)
        .chain(apps)
        .chain(windows)
        .find(|program| is_executable(program))
        .or_else(|| COMMANDS.iter().find_map(|name| find_on_path(name)))
}
