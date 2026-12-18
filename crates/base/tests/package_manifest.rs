use std::fs;
use std::path::{Path, PathBuf};

use horon_agent_base::packages::validate_package;
use tempfile::{TempDir, tempdir};

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => panic!("package_manifest needs a supported runner, got {os}/{arch}"),
    }
}

fn binary_name() -> &'static str {
    if std::env::consts::OS == "windows" {
        "bin/child.exe"
    } else {
        "bin/child"
    }
}

fn extension(tail: &str, version: &str, artifact: &str, target: &str) -> String {
    format!(
        r#"
schema_version = 1
id = "hello"
version = "{version}"
name = "Hello"
protocol = "1.0"
{tail}
[targets]
{target} = "{artifact}"
"#
    )
}

fn fixture(nested: bool) -> (TempDir, PathBuf) {
    let root = tempdir().unwrap();
    let directory = if nested {
        root.path().join("native")
    } else {
        root.path().to_owned()
    };
    fs::create_dir_all(directory.join("bin")).unwrap();
    fs::copy(std::env::current_exe().unwrap(), directory.join(binary_name())).unwrap();
    fs::write(
        directory.join("extension.toml"),
        extension("", "1.2.3-beta.1+local.007", binary_name(), host_target()),
    )
    .unwrap();
    (root, directory)
}

fn rejected(root: &Path, reason: &str) {
    let message = format!("{:#}", validate_package(root).unwrap_err());
    assert!(message.contains(reason), "expected {reason:?}, got {message}");
}

#[test]
fn rejects_path_escape_and_reserved_windows_paths_on_every_runner() {
    let (root, _) = fixture(false);
    for path in [
        "../bin/child",
        "/bin/child",
        "C:/child.exe",
        "bin//child",
        "bin/CON.exe",
        "bin/COM1.exe",
        "bin/lpt9.exe",
    ] {
        fs::write(
            root.path().join("extension.toml"),
            extension("", "1.2.3", path, host_target()),
        )
        .unwrap();
        rejected(root.path(), "invalid package-relative path");
    }
    let allowed_name = "bin/COM10.exe";
    fs::copy(std::env::current_exe().unwrap(), root.path().join(allowed_name)).unwrap();
    fs::write(
        root.path().join("extension.toml"),
        extension("", "1.2.3", allowed_name, host_target()),
    )
    .unwrap();
    let validated = validate_package(root.path()).expect("COM10 is not a reserved Windows device name");
    assert_eq!(validated.executable, Path::new(allowed_name));
}
