//! Prepare a pi source only on explicit install. The daemon receives an ordinary
//! extension directory and never resolves npm packages or executes source code.

use std::env;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use tempfile::TempDir;

fn declares_pi(root: &Path) -> Result<bool> {
    if !root.is_dir() || root.join("extension.toml").try_exists()? || root.join("plugin.toml").try_exists()? {
        return Ok(false);
    }
    let path = root.join("package.json");
    if !path.try_exists()? {
        return Ok(false);
    }
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("inspect {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() <= 1_048_576,
        "expected a regular package.json up to 1 MiB: {}",
        path.display()
    );
    let text = std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let pkg: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("parse {}", path.display()))?;
    Ok(pkg.pointer("/pi/extensions").is_some())
}

pub(super) fn prepare(source: &Path, discover: bool) -> Result<Option<TempDir>> {
    let npm = source.to_str().is_some_and(|s| s.starts_with("npm:"));
    let script = matches!(
        source.extension().and_then(|e| e.to_str()),
        Some("ts" | "js" | "mjs" | "mts" | "cjs" | "cts")
    );
    if !discover && !npm && (!script || source.is_dir()) && !declares_pi(source)? {
        return Ok(None);
    }
    ensure!(
        !crate::hosting::current()?.is_hosted(),
        "pi imports require a local, non-hosted installation"
    );
    let input = if npm {
        source.to_owned()
    } else {
        source.canonicalize().context("resolve pi source")?
    };
    let path = env::var_os("PATH").context("pi imports need Node.js and npm on PATH")?;
    let root = if input.is_file() {
        input.parent().unwrap_or(&input)
    } else {
        &input
    };
    let paths: Vec<_> = env::split_paths(&path)
        .filter(|dir| dir.is_absolute() && (npm || !dir.starts_with(root)))
        .collect();
    let node = paths
        .iter()
        .map(|dir| dir.join(format!("node{}", env::consts::EXE_SUFFIX)))
        .find(|file| file.is_file())
        .context("pi imports require Node.js 22.18+ and npm on PATH")?;
    let stage = tempfile::Builder::new().prefix("horon-pi-").tempdir()?;
    for (name, body) in [
        ("install.mjs", include_str!("pi/install.mjs")),
        ("host.cjs", include_str!("pi/host.cjs")),
        ("guest.js", include_str!("pi/guest.js")),
    ] {
        std::fs::write(stage.path().join(name), body)?;
    }
    let mut child = Command::new(node);
    child
        .current_dir(stage.path())
        .env_clear()
        .env("PATH", env::join_paths(paths)?)
        .env("HOME", stage.path())
        .env("USERPROFILE", stage.path())
        .env("TEMP", stage.path())
        .env("TMP", stage.path());
    for key in ["SystemRoot", "WINDIR", "LOCALAPPDATA", "APPDATA"] {
        if let Some(value) = env::var_os(key) {
            child.env(key, value);
        }
    }
    let status = child
        .args(["--max-old-space-size=384", "--", "install.mjs"])
        .arg(input)
        .stdin(Stdio::null())
        .status()
        .context("start pi importer")?;
    ensure!(status.success(), "pi import failed before catalog publication");
    Ok(Some(stage))
}
